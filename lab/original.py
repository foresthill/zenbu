"""What the original implementation says, for core/tests/model.rs to agree with."""
import json, sys
from sentence_transformers import SentenceTransformer

m = SentenceTransformer(sys.argv[1], device="cpu")
d = json.load(open("lab/data.json"))
texts = ["検索文書: " + f for f in d["tune"]["files"][:25]] + ["検索クエリ: " + q[0] for q in d["test"]["queries"][:15]]
texts += ["a", "Hello, world! 123", "  two  spaces ", "😀絵文字👨‍👩‍👧と𠮷野家", "ｶﾞｲﾄﾞ が か\u3099", "あ" * 200, "Ωμέγα привет", "\tタブ\n改行", ""]
out = []
for t in texts:
    out.append({"text": t, "tokens": m.tokenizer(t)["input_ids"], "vector": m.encode([t], normalize_embeddings=True)[0].tolist()})
json.dump(out, open(sys.argv[2], "w"), ensure_ascii=False)
