import Foundation
import NaturalLanguage
struct D: Decodable { let files: [String]; let queries: [Q] }
struct Q: Decodable { let q: String; let want: [String]
  init(from d: Decoder) throws { var c = try d.unkeyedContainer(); q = try c.decode(String.self); want = try c.decode([String].self) } }
let d = try JSONDecoder().decode(D.self, from: Data(contentsOf: URL(fileURLWithPath: "lab/data.json")))
guard let m = NLContextualEmbedding(language: .japanese) else { print("RESULT apple: no Japanese model"); exit(0) }
if !m.hasAvailableAssets {
  let s = DispatchSemaphore(value: 0)
  m.requestAssets { r, e in print("assets", r.rawValue, e as Any); s.signal() }
  if s.wait(timeout: .now() + 240) == .timedOut { print("RESULT apple: assets did not arrive"); exit(0) }
}
try m.load()
func embed(_ t: String) throws -> [Double] {
  let r = try m.embeddingResult(for: t, language: .japanese)
  var v = [Double](repeating: 0, count: m.dimension)
  r.enumerateTokenVectors(in: t.startIndex..<t.endIndex) { x, _ in for i in 0..<v.count { v[i] += x[i] }; return true }
  let n = sqrt(v.reduce(0) { $0 + $1 * $1 }); return v.map { $0 / max(n, 1e-9) }
}
var docs = try d.files.map { try embed(($0 as NSString).deletingPathExtension.replacingOccurrences(of: "_", with: " ")) }
let mean = (0..<m.dimension).map { i in docs.reduce(0) { $0 + $1[i] } / Double(docs.count) }
var t1 = 0, t3 = 0
let start = Date()
for q in d.queries {
  let v = try embed(q.q)
  let s = docs.map { zip(zip(v, $0), mean).reduce(0.0) { $0 + ($1.0.0 - $1.1) * ($1.0.1 - $1.1) } }
  let best = s.indices.sorted { s[$0] > s[$1] }.prefix(3).map { d.files[$0] }
  if q.want.contains(best[0]) { t1 += 1 } else { print("  MISS", q.q, best) }
  if best.contains(where: q.want.contains) { t3 += 1 }
}
print("RESULT apple NLContextualEmbedding top1 \(t1)/20 top3 \(t3)/20 query \(Int(Date().timeIntervalSince(start) * 50))ms")
