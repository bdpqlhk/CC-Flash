import unittest

from release_history import check_history, platform_versions


def config(code, mac):
    return {"bundle": {"android": {"versionCode": code}, "macOS": {"bundleVersion": mac}}}


class ReleaseHistoryTests(unittest.TestCase):
    def test_only_exact_current_tag_and_non_release_names_are_skipped(self):
        check_history("v1.10.0", config(11000000, "1.10.0"),
                      ["v1.10.0", "v2.0.0-rc1", "nightly", "v1.9.9.9"],
                      {"v1.9.9.9": config(10900909, "1.9.9.9")}.__getitem__)

    def test_tag_must_increase_even_when_platform_numbers_increase(self):
        for current, prior in [("v1.0.0", "v1.0.0.0"), ("v1.0.0.0", "v1.0.0"),
                               ("v1.0.1", "v1.0.01"), ("v1.9.0", "v1.10.0")]:
            with self.subTest(current=current, prior=prior), self.assertRaisesRegex(ValueError, "newer"):
                check_history(current, config(99999999, "9"), [prior], lambda _: {})

    def test_current_tag_requires_canonical_segments(self):
        for tag in ["v01.0.0", "v1.00.0", "v1.0.01", "v1.0.0.00", "v1.100.0",
                    "v1.2", "v1.2.3.", "v1.2.3.4.5", "1.2.3", "v1.2.3-rc"]:
            with self.subTest(tag=tag), self.assertRaisesRegex(ValueError, "canonical"):
                check_history(tag, config(1, "1"), [], None)

    def test_platform_numbers_must_exceed_even_non_latest_releases(self):
        for field, values in [("versionCode", [config(10300000, "1"), config(10300001, "1")]),
                              ("bundleVersion", [config(1, "1.3"), config(1, "1.3.0.1")])]:
            for old in values:
                history = {"v1.2.9": {}, "v1.0.0": old}
                with self.subTest(old=old), self.assertRaisesRegex(ValueError, field):
                    check_history("v1.3.0", config(10300000, "1.3.0"), history, history.__getitem__)

    def test_legacy_defaults_are_per_field(self):
        for bundle, expected in [({}, (10200304, "1.2.304")),
                                 ({"android": {"versionCode": 7}}, (7, "1.2.304")),
                                 ({"macOS": {"bundleVersion": "1.2.3.4"}}, (10200304, "1.2.3.4"))]:
            with self.subTest(bundle=bundle):
                self.assertEqual(platform_versions({"bundle": bundle}, "v1.2.3.4", True), expected)

    def test_bad_recorded_fields_do_not_use_fallback(self):
        for bad in [config(None, "1.0"), config(1, "1.beta")]:
            with self.subTest(bad=bad), self.assertRaises(ValueError):
                platform_versions(bad, "v1.0.0", True)


if __name__ == "__main__":
    unittest.main()
