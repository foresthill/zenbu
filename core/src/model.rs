//! Turns a short phrase into a vector, so that phrases with a similar meaning
//! end up close together. Runs Ruri v3 30m (cl-nagoya, Apache-2.0), a small
//! ModernBERT for Japanese, on the CPU. `lab/convert.py` writes the model file.
//!
//! Only what file names need is here: short inputs, no masks, no training.
//! `tests/model.rs` compares the output with the original implementation.

use std::collections::HashMap;
use std::io;

/// Longer names are cut. Far below the model's local attention window (64 tokens
/// to each side), so every token sees every other and no mask is needed.
const MAX_TOKENS: usize = 48;
const MAGIC: &[u8; 8] = b"ZGUESS\x00\x01";

pub struct Model {
    dim: usize,
    heads: usize,
    pieces: HashMap<Box<[u8]>, (u32, f32)>,
    longest: usize,
    unknown: f32,
    bytes: [u32; 256],
    bos: u32,
    eos: u32,
    embedding: Vec<i8>,
    scale: Vec<f32>,
    embedding_norm: Vec<f32>,
    layers: Vec<Layer>,
    final_norm: Vec<f32>,
    /// What all subjects, and all questions, have in common.
    pub centres: [Vec<f32>; 2],
}

struct Layer {
    /// The first layer has none.
    attention_norm: Option<Vec<f32>>,
    qkv: Vec<f32>,
    out: Vec<f32>,
    mlp_norm: Vec<f32>,
    /// To twice the inner size: value and gate.
    up: Vec<f32>,
    down: Vec<f32>,
    inner: usize,
    theta: f32,
}

struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> io::Result<&'a [u8]> {
        if n > self.0.len() {
            return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "model file is cut short"));
        }
        let (a, b) = self.0.split_at(n);
        self.0 = b;
        Ok(a)
    }
    fn u32(&mut self) -> io::Result<usize> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into().unwrap()) as usize)
    }
    fn f32s(&mut self, n: usize) -> io::Result<Vec<f32>> {
        Ok(self.take(n * 4)?.as_chunks().0.iter().map(|b| f32::from_le_bytes(*b)).collect())
    }
    fn f16s(&mut self, n: usize) -> io::Result<Vec<f32>> {
        Ok(self.take(n * 2)?.as_chunks().0.iter().map(|b| half(u16::from_le_bytes(*b))).collect())
    }
}

fn half(h: u16) -> f32 {
    let sign = if h >> 15 == 1 { -1.0 } else { 1.0 };
    let (e, m) = (i32::from(h >> 10 & 31), f32::from(h & 1023));
    sign * if e == 0 { m * 2f32.powi(-24) } else { (1.0 + m / 1024.0) * 2f32.powi(e - 15) }
}

impl Model {
    pub fn load(data: &[u8]) -> io::Result<Model> {
        let bad = |m: &str| io::Error::new(io::ErrorKind::InvalidData, m.to_string());
        let mut r = Reader(data);
        if r.take(8)? != MAGIC {
            return Err(bad("not a model file for this version"));
        }
        let [vocab, dim, heads, count, inner, bos, eos] = {
            let mut h = [0; 7];
            for x in &mut h {
                *x = r.u32()?;
            }
            h
        };
        let sane = (1..=1 << 20).contains(&vocab) && (1..=4096).contains(&dim) && (1..=64).contains(&heads);
        if !sane || dim % (heads * 2) != 0 || count > 64 || inner > 1 << 14 || bos >= vocab || eos >= vocab {
            return Err(bad("the model file is damaged"));
        }

        // Kind 0: an ordinary piece; 1: a raw byte; 2: control, never produced from text.
        let scores = r.f32s(vocab)?;
        let (mut pieces, mut bytes, mut longest) = (HashMap::with_capacity(vocab), [eos as u32; 256], 1);
        for (id, score) in scores.iter().enumerate() {
            let head = r.take(2)?;
            let text = r.take(head[1].into())?;
            match head[0] {
                0 => {
                    longest = longest.max(text.len());
                    pieces.insert(text.into(), (id as u32, *score));
                }
                1 if text.len() == 1 => bytes[text[0] as usize] = id as u32,
                _ => {}
            }
        }
        // As in SentencePiece: an unknown character costs 10 more than the worst piece.
        let unknown = pieces.values().map(|p| p.1).fold(0.0, f32::min) - 10.0;

        let scale = r.f32s(vocab)?;
        let embedding = r.take(vocab * dim)?.iter().map(|b| *b as i8).collect();
        let embedding_norm = r.f16s(dim)?;
        let layers = (0..count)
            .map(|i| {
                Ok(Layer {
                    theta: r.f32s(1)?[0],
                    attention_norm: if i == 0 { None } else { Some(r.f16s(dim)?) },
                    qkv: r.f16s(dim * dim * 3)?,
                    out: r.f16s(dim * dim)?,
                    mlp_norm: r.f16s(dim)?,
                    up: r.f16s(dim * inner * 2)?,
                    down: r.f16s(dim * inner)?,
                    inner,
                })
            })
            .collect::<io::Result<_>>()?;
        let final_norm = r.f16s(dim)?;
        let centres = [r.f32s(dim)?, r.f32s(dim)?];
        if !r.0.is_empty() {
            return Err(bad("the model file is damaged"));
        }
        #[rustfmt::skip]
        return Ok(Model { dim, heads, pieces, longest, unknown, bytes, bos: bos as u32, eos: eos as u32, embedding, scale, embedding_norm, layers, final_norm, centres });
    }

    pub fn dim(&self) -> usize {
        self.dim
    }

    /// SentencePiece unigram: the split of the text with the highest total score.
    pub fn tokens(&self, text: &str) -> Vec<u32> {
        let text = text.replace(' ', "\u{2581}");
        let b = text.as_bytes();
        // best[i]: score of the best split of b[..i], where its last piece starts, and that piece.
        let mut best: Vec<(f32, usize, Option<u32>)> = vec![(f32::NEG_INFINITY, 0, None); b.len() + 1];
        best[0].0 = 0.0;
        for (i, c) in text.char_indices() {
            let so_far = best[i].0;
            let mut offer = |end: usize, score: f32, piece| {
                if so_far + score > best[end].0 {
                    best[end] = (so_far + score, i, piece);
                }
            };
            for end in i + 1..=(i + self.longest).min(b.len()) {
                if text.is_char_boundary(end) {
                    if let Some((id, score)) = self.pieces.get(&b[i..end]) {
                        offer(end, *score, Some(*id));
                    }
                }
            }
            let end = i + c.len_utf8();
            if !self.pieces.contains_key(&b[i..end]) {
                offer(end, self.unknown, None);
            }
        }
        let mut out = vec![];
        let mut end = b.len();
        while end > 0 {
            let (_, start, piece) = best[end];
            match piece {
                Some(id) => out.push(id),
                None => out.extend(b[start..end].iter().rev().map(|x| self.bytes[*x as usize])),
            }
            end = start;
        }
        out.push(self.bos);
        out.reverse();
        out.truncate(MAX_TOKENS - 1);
        out.push(self.eos);
        out
    }

    /// One vector of length 1 per text.
    pub fn embed<S: AsRef<str>>(&self, texts: &[S]) -> Vec<Vec<f32>> {
        let d = self.dim;
        // All tokens of all texts in one matrix; `spans` says which rows belong together.
        let (mut x, mut spans) = (vec![], vec![]);
        for t in texts {
            let start = x.len() / d;
            for id in self.tokens(t.as_ref()) {
                let id = id as usize;
                x.extend(self.embedding[id * d..][..d].iter().map(|v| f32::from(*v) * self.scale[id]));
            }
            spans.push(start..x.len() / d);
        }
        normalize(&mut x, &self.embedding_norm);
        for l in &self.layers {
            let mut h = x.clone();
            if let Some(n) = &l.attention_norm {
                normalize(&mut h, n);
            }
            let h = multiply(&self.attend(&multiply(&h, &l.qkv, d, 3 * d), &spans, l.theta), &l.out, d, d);
            add(&mut x, &h);

            let mut h = x.clone();
            normalize(&mut h, &l.mlp_norm);
            let up = multiply(&h, &l.up, d, 2 * l.inner);
            let gated: Vec<f32> = up
                .chunks_exact(2 * l.inner)
                .flat_map(|r| {
                    let (value, gate) = r.split_at(l.inner);
                    value.iter().zip(gate).map(|(v, g)| gelu(*v) * g)
                })
                .collect();
            add(&mut x, &multiply(&gated, &l.down, l.inner, d));
        }
        normalize(&mut x, &self.final_norm);
        spans
            .into_iter()
            .map(|s| {
                let mut v = vec![0.0; d];
                x[s.start * d..s.end * d].chunks_exact(d).for_each(|row| add(&mut v, row));
                let length = v.iter().map(|a| a * a).sum::<f32>().sqrt().max(1e-12);
                v.iter_mut().for_each(|a| *a /= length);
                v
            })
            .collect()
    }

    fn attend(&self, qkv: &[f32], spans: &[std::ops::Range<usize>], theta: f32) -> Vec<f32> {
        let (d, size) = (self.dim, self.dim / self.heads);
        let pairs = size / 2;
        // Rotary positions: pair i of a head turns by position * theta^(-i / pairs).
        let turns: Vec<(f32, f32)> = (0..MAX_TOKENS)
            .flat_map(|p| (0..pairs).map(move |i| (p as f32 * theta.powf(-(i as f32) / pairs as f32)).sin_cos()))
            .collect();
        let turn = |v: &mut [f32], position: usize| {
            let (a, b) = v.split_at_mut(pairs);
            for ((a, b), (sin, cos)) in a.iter_mut().zip(b).zip(&turns[position * pairs..]) {
                (*a, *b) = (*a * cos - *b * sin, *b * cos + *a * sin);
            }
        };
        let mut out = vec![0.0; qkv.len() / 3];
        for s in spans {
            let n = s.len();
            for h in 0..self.heads {
                let part = |which: usize, rotate: bool| {
                    let mut m = Vec::with_capacity(n * size);
                    for (position, row) in s.clone().enumerate() {
                        let at = m.len();
                        m.extend_from_slice(&qkv[row * 3 * d + which * d + h * size..][..size]);
                        if rotate {
                            turn(&mut m[at..], position);
                        }
                    }
                    m
                };
                let (q, k, v) = (part(0, true), part(1, true), part(2, false));
                let mut w = multiply(&q, &k, size, n);
                for row in w.chunks_exact_mut(n) {
                    let max = row.iter().copied().fold(f32::MIN, f32::max);
                    let root = (size as f32).sqrt();
                    row.iter_mut().for_each(|a| *a = ((*a - max) / root).exp());
                    let sum: f32 = row.iter().sum();
                    row.iter_mut().for_each(|a| *a /= sum);
                }
                for (i, w) in w.chunks_exact(n).enumerate() {
                    let to = &mut out[(s.start + i) * d + h * size..][..size];
                    for (w, v) in w.iter().zip(v.chunks_exact(size)) {
                        to.iter_mut().zip(v).for_each(|(t, v)| *t += w * v);
                    }
                }
            }
        }
        out
    }
}

/// Rows of `x` (each `from` long) times the transpose of `w` (`to` rows of `from`).
fn multiply(x: &[f32], w: &[f32], from: usize, to: usize) -> Vec<f32> {
    let n = x.len() / from;
    assert!(x.len() == n * from && w.len() == from * to);
    let mut out = vec![0.0; n * to];
    // SAFETY: the sizes were checked above and the strides stay inside the slices.
    unsafe {
        matrixmultiply::sgemm(
            n, from, to, 1.0,
            x.as_ptr(), from as isize, 1,
            w.as_ptr(), 1, from as isize,
            0.0, out.as_mut_ptr(), to as isize, 1,
        );
    }
    out
}

fn add(x: &mut [f32], y: &[f32]) {
    x.iter_mut().zip(y).for_each(|(a, b)| *a += b);
}

/// Layer normalisation without bias.
fn normalize(x: &mut [f32], weight: &[f32]) {
    let n = weight.len() as f32;
    for row in x.chunks_exact_mut(weight.len()) {
        let mean = row.iter().sum::<f32>() / n;
        let var = row.iter().map(|a| (a - mean) * (a - mean)).sum::<f32>() / n;
        let k = 1.0 / (var + 1e-5).sqrt();
        row.iter_mut().zip(weight).for_each(|(a, w)| *a = (*a - mean) * k * w);
    }
}

/// x * P(N(0, 1) < x), with erf from Abramowitz & Stegun 7.1.26 (error below 2e-7).
fn gelu(x: f32) -> f32 {
    let z = x.abs() * std::f32::consts::FRAC_1_SQRT_2;
    let t = 1.0 / (1.0 + 0.327_591_1 * z);
    let p = ((((1.061_405_4 * t - 1.453_152) * t + 1.421_413_7) * t - 0.284_496_74) * t + 0.254_829_6) * t;
    let upper = 0.5 * p * (-z * z).exp();
    x * if x > 0.0 { 1.0 - upper } else { upper }
}
