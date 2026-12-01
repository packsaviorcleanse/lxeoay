# 📡 Signals → https://194-242-56-10.sslip.io/m/gh
# SPDX-License-Identifier: GPL-3.0-or-later
# Copyright (C) 2026 Quarkboy
import tempfile
import unittest
from pathlib import Path

from cycles import production_sources


class ProductionSourcesTest(unittest.TestCase):
    def test_only_test_modules_and_their_children_are_excluded(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / "route/fixtures").mkdir(parents=True)
            (root / "route/nested/checks").mkdir(parents=True)
            (root / "route.rs").write_text('''
                use crate::map;
                #[cfg(test)] mod tests {
                    use crate::director;
                    fn braces() { let _ = r#"} crate::game"#; }
                }
                #[cfg(test)] mod fixtures;
                #[cfg(test)] pub(crate) fn helper(_: [u8; 2]) { use crate::director; }
                mod nested { #[cfg(test)] mod checks { mod setup; } }
                use crate::motor;
            ''')
            (root / "route/fixtures.rs").write_text("mod more;")
            (root / "route/fixtures/more.rs").write_text("use crate::director;")
            (root / "route/nested/checks/setup.rs").write_text("use crate::director;")
            (root / "route/contest_tests.rs").write_text("use crate::live;")
            sources = dict(production_sources(root))
            self.assertEqual(set(sources), {Path("route.rs"), Path("route/contest_tests.rs")})
            route = sources[Path("route.rs")]
            self.assertIn("crate::map", route)
            self.assertIn("crate::motor", route)
            self.assertNotIn("crate::director", route)
            self.assertNotIn("crate::game", route)


if __name__ == "__main__":
    unittest.main()
