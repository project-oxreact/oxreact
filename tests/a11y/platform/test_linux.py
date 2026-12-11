# SPDX-License-Identifier: MIT
import unittest
from unittest.mock import Mock, patch

from linux import read_application, wait_for

try:
    import gi
    gi.require_version("Atspi", "2.0")
    from gi.repository import Atspi, GLib
except (ImportError, ValueError):
    Atspi = None


@unittest.skipIf(Atspi is None, "requires Python GI with AT-SPI")
class TeardownReads(unittest.TestCase):
    def desktop(self, app):
        root = Mock()
        root.get_child_count.return_value = 1
        root.get_child_at_index.return_value = app
        app.get_process_id.return_value = 42
        return root

    def test_vanished_child_restarts_the_read_from_the_desktop(self):
        stale, fresh = Mock(), Mock()
        stale.get_child_count.side_effect = GLib.Error(
            "/org/a11y/atspi/accessible/2/123", "atspi_error", 1)
        fresh.get_child_count.return_value = 0
        first, second = self.desktop(stale), self.desktop(fresh)
        with patch.object(Atspi, "get_desktop", side_effect=[first, second]):
            self.assertTrue(wait_for("window to close", lambda: read_application(
                42, lambda app: app.get_child_count() == 0)))
        first.clear_cache.assert_called_once_with()
        fresh.get_child_count.assert_called_once_with()

    def test_unrelated_bus_failure_is_reported(self):
        app = Mock()
        app.get_child_count.side_effect = GLib.Error("bus disconnected", "atspi_error", 1)
        root = self.desktop(app)
        with patch.object(Atspi, "get_desktop", return_value=root):
            with self.assertRaisesRegex(GLib.Error, "bus disconnected"):
                read_application(42, lambda current: current.get_child_count())
        root.clear_cache.assert_not_called()


if __name__ == "__main__":
    unittest.main()
