"""Writes the model file that core/src/model.rs reads, from cl-nagoya/ruri-v3-30m.

    python3 lab/convert.py MODEL_DIRECTORY OUT.bin      (needs sentence-transformers)

Two thirds of the model is the table of word vectors, so that is stored as bytes
with one scale per word; everything else as 16-bit floats.

The model gives all short phrases much the same vector (closeness about 0.8 for
unrelated ones). The average over everyday words is that common part; it goes
into the file so that it can be taken out.
"""
import json, re, struct, sys
import numpy as np, sentencepiece
from sentence_transformers import SentenceTransformer

src, out = sys.argv[1:]
c = json.load(open(f"{src}/config.json"))
raw = open(f"{src}/model.safetensors", "rb").read()
n = struct.unpack("<Q", raw[:8])[0]
head = json.loads(raw[8 : 8 + n])
KIND = {"F32": np.float32, "F16": np.float16}


def tensor(name):
    t = head.get(name) or head["model." + name]
    a, b = t["data_offsets"]
    return np.frombuffer(raw[8 + n + a : 8 + n + b], KIND[t["dtype"]]).reshape(t["shape"]).astype(np.float32)


def f16(name):
    return tensor(name).astype("<f2").tobytes()


sp = sentencepiece.SentencePieceProcessor(model_file=f"{src}/tokenizer.model")
vocab = tensor("embeddings.tok_embeddings.weight")
pieces = []
for i in range(len(vocab)):
    if i >= sp.get_piece_size() or sp.is_control(i) or sp.is_unknown(i) or sp.is_unused(i):
        pieces.append((0.0, 2, b""))
    elif m := re.fullmatch(r"<0x([0-9A-F]{2})>", sp.id_to_piece(i)):
        pieces.append((0.0, 1, bytes([int(m[1], 16)])))
    else:
        text = sp.id_to_piece(i).encode()
        pieces.append((sp.get_score(i), 0, text) if len(text) < 256 else (0.0, 2, b""))

# Everyday words from many fields; none are taken from lab/data.json.
WORDS = """仕事 買物 天気 野球 政治 法律 経済 科学 歴史 地理 数学 化学 物理 医学 薬 食事 飲み物 野菜 果物 魚 肉 花 木 山 川 海 空 星
季節 春 夏 秋 冬 朝 夜 時計 電話 手紙 新聞 雑誌 辞書 地図 椅子 机 服 靴 帽子 鞄 傘 眼鏡 道具 機械 工場 農業 建築 道路 橋 駅 港 市場 銀行 郵便 警察 消防
役所 神社 寺 教会 祭り 遊び 玩具 人形 スポーツ サッカー ゲーム 映画 演劇 美術館 図書館 動物園 友達 家族 先生 医者 社長 店員 名前 住所 番号 日記 計画 一覧
記録 報告 説明 案内 申請 連絡 確認 準備 整理 掃除 洗濯 修理 練習 試験 研究 発表 相談 約束 感謝 連休 document list data notes letter schedule project test""".split()
encoder = SentenceTransformer(src, device="cpu")
centres = [encoder.encode([p + w for w in WORDS], normalize_embeddings=True).mean(0) for p in ("検索文書: ", "検索クエリ: ")]

every = c["global_attn_every_n_layers"]
with open(out, "wb") as f:
    f.write(b"ZGUESS\x00\x01")
    f.write(struct.pack("<7I", len(vocab), c["hidden_size"], c["num_attention_heads"], c["num_hidden_layers"], c["intermediate_size"], c["bos_token_id"], c["eos_token_id"]))
    f.write(np.array([p[0] for p in pieces], "<f4").tobytes())
    for _, kind, text in pieces:
        f.write(bytes([kind, len(text)]) + text)
    scale = np.maximum(np.abs(vocab).max(1), 1e-9) / 127
    f.write(scale.astype("<f4").tobytes())
    f.write(np.round(vocab / scale[:, None]).astype(np.int8).tobytes())
    f.write(f16("embeddings.norm.weight"))
    for i in range(c["num_hidden_layers"]):
        l = f"layers.{i}."
        f.write(struct.pack("<f", c["global_rope_theta"] if i % every == 0 else c["local_rope_theta"]))
        for name in ["attn_norm", "attn.Wqkv", "attn.Wo", "mlp_norm", "mlp.Wi", "mlp.Wo"]:
            if i or name != "attn_norm":
                f.write(f16(f"{l}{name}.weight"))
    f.write(f16("final_norm.weight"))
    for v in centres:
        f.write(v.astype("<f4").tobytes())
