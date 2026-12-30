import unittest

import report


class ReportTest(unittest.TestCase):
    def test_personal_data_is_masked(self):
        text = "/home/alice/x '/run/media/alice/usb' host=box ALICE Smith R5ABC123XYZ a.b@mail.example"
        out = report.mask(text, "alice", "box", ["Smith"], ["R5ABC123XYZ"])
        self.assertEqual(out, "/home/<USER>/x '/run/media/<USER>/usb' host=<HOST> <USER> <USER> <SERIAL> <MAIL>")

    def test_a_name_inside_a_longer_word_stays(self):
        url = "https://github.com/alicexyz/cabledeck"
        self.assertEqual(report.mask(url, "alice"), url)

    def test_summary_and_title(self):
        diag = "CableDeck teşhis\n  Masaüstü      KDE (Wayland)\n  GPU           x\n\n[SORUN TESPİTİ]\n  SORUN: izin yok\n"
        lines = report.summary(diag)
        self.assertEqual(lines, ["Masaüstü: KDE (Wayland)", "SORUN: izin yok"])
        self.assertEqual(report.title("1", lines), "[v1] izin yok")
        self.assertEqual(report.title("1", []), "[v1] Sorun bildirimi")

    def test_url_length_is_limited(self):
        url = report.issue_url("t" * 120, "1.1.0", "Linux", ["ş" * 90] * 40)
        self.assertLessEqual(len(url), report.MAX_URL_LENGTH)
        self.assertIn("title=ttt", url)


if __name__ == "__main__":
    unittest.main()
