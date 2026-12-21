"""Pruebas sin red del análisis de TikTok (URLs, comentarios, metadatos, OCR y selección de cuadros)."""
import json
import tempfile
import unittest
from pathlib import Path

from transcriptex.keyframes import (
    Frame, consolidate_text, detect_entities, info_score, join_ocr_chars, select_frames, text_similarity,
)
from transcriptex.tiktok_analysis import (
    build_comment_tree, build_metadata, classify_comment, render_comments_md, render_summary_md,
    summarize_comments, write_index,
)
from transcriptex.tiktok_client import (
    TikTokClient, TikTokRef, extract_item_struct, is_tiktok_url, normalize_comment, parse_tiktok_url,
    pick_top_videos,
)


def raw_comment(cid, text, uid="u1", username="cliente", t=100, replies=0, reply_to="0", likes=0):
    return {"cid": cid, "text": text, "create_time": t, "digg_count": likes, "reply_comment_total": replies,
            "reply_to_reply_id": reply_to, "user": {"uid": uid, "unique_id": username, "nickname": username}}


class UrlTests(unittest.TestCase):
    def test_fullwidth_at_and_kinds(self):
        ref = parse_tiktok_url("https://www.tiktok.com/＠daenerysimportaciones/video/7717849861403446548?lang=es")
        self.assertEqual((ref.kind, ref.username, ref.item_id), ("video", "daenerysimportaciones", "7717849861403446548"))
        self.assertEqual(ref.url, "https://www.tiktok.com/@daenerysimportaciones/video/7717849861403446548")
        self.assertEqual(parse_tiktok_url("tiktok.com/@a.b/photo/123").kind, "photo")
        self.assertEqual(parse_tiktok_url("https://www.tiktok.com/@yeswinsac").kind, "profile")

    def test_short_link_uses_resolver(self):
        ref = parse_tiktok_url("https://vm.tiktok.com/ZMabc/",
                               resolver=lambda u: "https://www.tiktok.com/@x/video/99?_r=1")
        self.assertEqual(ref.item_id, "99")

    def test_rejects_other_hosts(self):
        with self.assertRaises(ValueError):
            parse_tiktok_url("https://www.youtube.com/watch?v=abc")
        self.assertTrue(is_tiktok_url("https://m.tiktok.com/@a/video/1"))
        self.assertFalse(is_tiktok_url("https://www.youtube.com/@a"))

    def test_extract_item_struct(self):
        payload = {"__DEFAULT_SCOPE__": {"webapp.video-detail": {"itemInfo": {"itemStruct": {"id": "5", "desc": "hola"}}}}}
        html = f'<script id="__UNIVERSAL_DATA_FOR_REHYDRATION__" type="application/json">{json.dumps(payload)}</script>'
        self.assertEqual(extract_item_struct(html)["desc"], "hola")
        self.assertIsNone(extract_item_struct("<html>captcha</html>"))

    def test_pick_top_videos(self):
        videos = [{"id": "a", "views": 5}, {"id": "b", "views": None}, {"id": "c", "views": 50}]
        self.assertEqual([v["id"] for v in pick_top_videos(videos, 2)], ["c", "a"])


class FakeClient(TikTokClient):
    def __init__(self, pages, replies):
        super().__init__(delay=0)
        self.pages, self.replies = pages, replies

    def get_json(self, url):
        if "/reply/" in url:
            return {"comments": self.replies, "has_more": 0, "cursor": 0}
        count = int(url.split("count=")[1].split("&")[0])
        cursor = int(url.split("cursor=")[1])
        return self.pages[(count, cursor)]


class CommentTests(unittest.TestCase):
    def test_fetch_merges_repeated_passes_and_replies(self):
        a, b, c = raw_comment("1", "precio?", replies=1), raw_comment("2", "x"), raw_comment("3", "y")
        pages = {
            (50, 0): {"total": 4, "comments": [a, b], "has_more": 1, "cursor": 50},
            (50, 50): {"comments": [b], "has_more": 0, "cursor": 100},   # página repetida y corta
            (20, 0): {"comments": [a, c], "has_more": 0, "cursor": 20},
            (30, 0): {"comments": [a], "has_more": 0, "cursor": 30},
        }
        reply = raw_comment("9", "S/25 la caja", uid="creator", username="tienda", t=200)
        data = FakeClient(pages, [reply]).fetch_comments("77")
        self.assertEqual(sorted(x["cid"] for x in data["comments"]), ["1", "2", "3"])
        self.assertEqual(data["comments"][0]["replies"][0]["text"], "S/25 la caja")

    def test_classification(self):
        self.assertIn("precio", classify_comment("¿Cuánto está la caja?"))
        self.assertIn("unidad_o_minimo", classify_comment("yo solo quiero 1 unidad"))
        self.assertIn("envio_provincia", classify_comment("hacen envíos a Arequipa?"))
        self.assertIn("contacto_whatsapp", classify_comment("pásame tu wsp"))
        self.assertIn("direccion", classify_comment("dónde queda la tienda"))
        self.assertIn("catalogo", classify_comment("tienen catálogo?"))
        self.assertEqual(classify_comment("qué bonito 😍"), [])

    def test_tree_and_summary(self):
        top = [normalize_comment(raw_comment("2", "precio x mayor?", t=300, replies=2, likes=5)),
               normalize_comment(raw_comment("1", "envían a provincia?", uid="u2", username="ana", t=100)),
               normalize_comment(raw_comment("3", "lindo", uid="u3", username="leo", t=400))]
        top[0]["replies"] = [
            normalize_comment(raw_comment("21", "S/25 caja de 15, escríbenos al wsp", uid="c", username="tienda", t=350)),
            normalize_comment(raw_comment("22", "gracias", t=360, reply_to="21")),
        ]
        tree = build_comment_tree(top, creator_uid="c", creator_username="tienda")
        self.assertEqual([n["cid"] for n in tree], ["1", "2", "3"])
        self.assertTrue(tree[1]["creator_replied"])
        self.assertEqual(tree[1]["replies"][1]["reply_to"], "tienda")
        summary = summarize_comments(tree, total_reported=5)
        self.assertEqual(summary["questions_top_level"], 2)
        self.assertEqual(summary["questions_unanswered_by_creator"], 1)
        self.assertEqual(summary["unanswered_questions"][0]["user"], "ana")
        self.assertEqual(summary["categories_top_level"]["envio_provincia"], 1)
        self.assertEqual(summary["creator_messages"], 1)
        self.assertIn("sin respuesta del creador", render_comments_md({"author": {"username": "tienda"}, "id": "1"}, tree))


ITEM = {
    "id": "7717849861403446548", "desc": "Mayorista #importaciones #CentroDeLima", "createTime": "1796951964",
    "author": {"id": "c", "uniqueId": "tienda", "nickname": "Tienda", "signature": "SOLO CAJA\nWA946095416"},
    "authorStats": {"followerCount": 94400, "heartCount": 278400, "videoCount": 2716},
    "stats": {"playCount": 14900, "diggCount": 198, "commentCount": 17, "shareCount": 129, "collectCount": "43"},
    "music": {"id": "1", "title": "sonido original", "authorName": "Tienda", "original": True},
    "video": {"duration": 59}, "textExtra": [{"hashtagName": "importaciones"}],
    "stickersOnItem": [{"stickerText": ["S/25 x caja de 15 "]}], "locationCreated": "PE",
}


class MetadataTests(unittest.TestCase):
    def test_build_metadata(self):
        ref = TikTokRef("video", "https://www.tiktok.com/@tienda/video/7717849861403446548", "tienda", ITEM["id"])
        m = build_metadata(ref, ITEM, {})
        self.assertEqual(m["stats"]["saves"], 43)
        self.assertEqual(m["author"]["followers"], 94400)
        self.assertEqual(m["author"]["bio_contacts"]["phones"], ["946095416"])
        self.assertEqual(m["hashtags"], ["importaciones", "CentroDeLima"])
        self.assertEqual(m["created"], "2026-12-10T20:19:24-05:00")
        self.assertEqual(m["on_screen_text_tiktok"], ["S/25 x caja de 15"])

    def test_metadata_falls_back_to_yt_dlp(self):
        ref = TikTokRef("video", "u", "tienda", "5")
        m = build_metadata(ref, None, {"id": "5", "view_count": 10, "uploader": "tienda", "duration": 9})
        self.assertEqual((m["stats"]["views"], m["duration_s"], m["sources"]["page_json"]), (10, 9, False))

    def test_summary_and_index(self):
        ref = TikTokRef("video", "u", "tienda", ITEM["id"])
        m = build_metadata(ref, ITEM, {})
        report = {"metadata": m, "transcript": {"segments": [{"start": 0, "end": 1, "text": "hola"}]},
                  "frames": {}, "comments": None, "detected": {"precios": ["S/25"]}, "warnings": [],
                  "generated_at": "x"}
        text = render_summary_md(report)
        self.assertIn("94 400 seguidores", text)
        self.assertIn("S/25", text)
        with tempfile.TemporaryDirectory() as tmp:
            folder = Path(tmp) / "@tienda" / "2026-12-10_1"
            folder.mkdir(parents=True)
            (folder / "analisis.json").write_text(json.dumps(report), encoding="utf-8")
            index = write_index(Path(tmp), [])
            self.assertIn("@tienda", index.read_text(encoding="utf-8"))


class KeyframeLogicTests(unittest.TestCase):
    def test_join_ocr_chars_inserts_spaces(self):
        chars = list("SCOOTERSORIGINAL")
        xs = [0, 27, 54, 81, 108, 135, 162, 189, 230, 257, 284, 311, 338, 365, 392, 419]
        boxes = [[[x, 0], [x + 20, 0], [x + 20, 30], [x, 30]] for x in xs]
        self.assertEqual(join_ocr_chars("SCOOTERSORIGINAL", chars, boxes), "SCOOTERS ORIGINAL")
        self.assertEqual(join_ocr_chars("ab", ["a"], boxes[:2]), "ab")

    def test_entities_and_score(self):
        found = detect_entities("S/25 x caja de 15 · WhatsApp +51 907 775 426 · PRECIO REFERENCIAL · cod: A12")
        self.assertIn("S/25", found["precios"])
        self.assertEqual(found["telefonos"], ["+51907775426"])
        self.assertEqual(found["codigos"], ["cod: A12"])
        rich = info_score([{"text": "S/25 x caja de 15", "confidence": 0.95}])
        poor = info_score([{"text": "hola", "confidence": 0.95}])
        self.assertGreater(rich, poor)

    def test_select_frames_drops_near_duplicates(self):
        def frame(t, h, text, score):
            f = Frame(t, b"", h, 0, "x", [{"text": text, "confidence": 1}] if text else [])
            f.score = score
            return f
        frames = [frame(0, 0b0, "S/25 x caja", 10), frame(3, 0b1, "S/25 x caja", 50),          # casi igual al primero
                  frame(6, (1 << 40) - 1, "Llantas anchas", 40), frame(9, (1 << 64) - 1, "", 1)]
        chosen = select_frames(frames, 3)
        self.assertEqual([f.t for f in chosen], [0, 6, 9])
        self.assertGreater(text_similarity("S/25 x caja", "s/25xcaja"), 0.9)

    def test_consolidate_text(self):
        f1 = Frame(0, b"", 0, 0, "", [{"text": "S/25 x caja de 15", "confidence": 0.95}])
        f2 = Frame(4, b"", 0, 0, "", [{"text": "S/25x caja de15", "confidence": 0.9},
                                       {"text": "5 PERSONAJES", "confidence": 0.9}])
        lines = consolidate_text([f1, f2])
        self.assertEqual([(l["text"], l["seen_in"]) for l in lines], [("S/25 x caja de 15", 2), ("5 PERSONAJES", 1)])


if __name__ == "__main__":
    unittest.main()
