"""Can a small local model guess a file from a vague phrase? Quality and CPU speed."""
import json, os, time, unicodedata, torch
from sentence_transformers import SentenceTransformer

d = json.load(open("lab/data.json"))
stem = [os.path.splitext(unicodedata.normalize("NFKC", f))[0].replace("_", " ") for f in d["files"]]
torch.set_num_threads(2)
for name, qp, dp in [("cl-nagoya/ruri-v3-30m", "検索クエリ: ", "検索文書: "), ("cl-nagoya/ruri-v3-70m", "検索クエリ: ", "検索文書: "),
                     ("intfloat/multilingual-e5-small", "query: ", "passage: ")]:
    m = SentenceTransformer(name, device="cpu")
    enc = lambda x, b=64: m.encode(x, batch_size=b, normalize_embeddings=True, convert_to_tensor=True)
    docs = enc([dp + s for s in stem])
    top1 = top3 = 0
    miss, lat = [], []
    for q, want in d["queries"]:
        t = time.perf_counter(); s = enc([qp + q])[0] @ docs.T; lat.append(time.perf_counter() - t)
        best = [d["files"][i] for i in s.argsort(descending=True)[:3]]
        top1 += best[0] in want; top3 += any(b in want for b in best)
        if best[0] not in want: miss.append((q, best))
    many = [dp + f"{s} {i}" for i in range(80) for s in stem]
    t = time.perf_counter(); enc(many, 256); rate = len(many) / (time.perf_counter() - t)
    print(f"RESULT {name} top1 {top1}/20 top3 {top3}/20 query {sorted(lat)[10]*1000:.0f}ms names/s {rate:.0f} params {sum(p.numel() for p in m.parameters())/1e6:.0f}M")
    for x in miss: print("  MISS", *x)
