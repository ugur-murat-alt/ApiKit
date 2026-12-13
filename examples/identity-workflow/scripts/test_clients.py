"""Regress the real stdlib CookieJar lock and browser-cookie attributes."""
import http.cookiejar
import unittest

from clients import clone_cookies


class CookieWitnessTest(unittest.TestCase):
    def test_cookie_snapshot_has_independent_records_and_preserves_security(self):
        source = http.cookiejar.CookieJar()
        source.set_cookie(http.cookiejar.Cookie(
            0, "__Host-apikit-session", "fixture", None, False,
            "localhost.local", False, False, "/", True, True,
            None, True, None, None, {"HttpOnly": None, "SameSite": "Lax"}, False,
        ))
        witness = clone_cookies(source)
        cookie = next(iter(witness))
        self.assertTrue(cookie.secure)
        self.assertTrue(cookie.has_nonstandard_attr("HttpOnly"))
        self.assertEqual(cookie.get_nonstandard_attr("SameSite"), "Lax")
        self.assertFalse(cookie.domain_specified)
        self.assertEqual(cookie.path, "/")
        cookie.value = "changed"
        cookie.set_nonstandard_attr("SameSite", "Strict")
        self.assertEqual(next(iter(source)).value, "fixture")
        self.assertEqual(next(iter(source)).get_nonstandard_attr("SameSite"), "Lax")
        source.clear()
        self.assertEqual(len(witness), 1)


if __name__ == "__main__":
    unittest.main()
