import importlib.util
from pathlib import Path
import tomllib
import unittest

spec = importlib.util.spec_from_file_location('configure', Path(__file__).parents[1]/'scripts/configure.py')
module = importlib.util.module_from_spec(spec)
spec.loader.exec_module(module)

CONFIG = '''# Keep my theme
[bar.default]
start = [ "launcher", "group:g1", "clock" ]
thickness = 35

    [[bar.default.capsule_group]]
    id = "g1"
    members = ["temp", "sysmon_3"]

[widget.clock]
color = "secondary"
'''

class ConfigTests(unittest.TestCase):
    def test_install_idempotent_and_remove(self):
        installed = module.patch(CONFIG)
        self.assertIn('# Keep my theme', installed)
        self.assertEqual(tomllib.loads(installed)['bar']['default']['start'], ['launcher','group:g1','mouse_charge','clock'])
        self.assertEqual(module.patch(installed), installed)
        self.assertEqual(module.patch(installed, remove=True), CONFIG)

    def test_multiline_and_state_override(self):
        text = CONFIG.replace('[ "launcher", "group:g1", "clock" ]', '[\n "launcher",\n "group:g1",\n "clock"\n]')
        installed = module.patch(text, state=True)
        self.assertNotIn('[widget.mouse_charge]', installed)
        self.assertIn('mouse_charge', tomllib.loads(installed)['bar']['default']['start'])
        self.assertEqual(module.patch('[theme]\nmode="dark"\n', state=True), '[theme]\nmode="dark"\n')

    def test_no_group_and_no_other_widget(self):
        text = '[bar.laptop]\nstart = ["clock"]\n'
        installed = module.patch(text)
        self.assertIn('start = ["clock", "mouse_charge"]', installed)
        removed = module.patch(installed, remove=True)
        self.assertEqual(removed, text)
        self.assertEqual(module.patch(removed, remove=True), removed)

    def test_explicit_target_and_state(self):
        text = CONFIG + '\n[bar.side]\nstart = ["clock"]\nend = []\n'
        target = module.placement(tomllib.loads(text), 'side', 'end')
        installed = module.patch(text, target=target)
        self.assertTrue(installed.startswith(CONFIG))
        self.assertIn('end = ["mouse_charge"]', installed)
        self.assertEqual(module.patch(installed), installed)
        self.assertEqual(module.patch(installed, remove=True), text)
        state = '[bar.side]\nend = ["volume"]\n'
        self.assertIn('["volume", "mouse_charge"]', module.patch(state, state=True, target=target))
        self.assertEqual(module.patch(CONFIG, state=True, target=target), CONFIG)

    def test_update_respects_manual_placement(self):
        text = CONFIG + ' \n[widget.mouse_charge]\ntype = "local/mouse-charge:battery"\n'
        text = text.replace('thickness', 'end = [ "mouse_charge", "wifi" ]\nthickness')
        self.assertEqual(module.patch(text), text)
        self.assertNotIn('mouse_charge', module.patch(text, remove=True))

    def test_removal_preserves_next_section_comments(self):
        text = module.patch(CONFIG) + '\n# Keyboard layout\n[keyboard]\nlayout = "us"\n'
        self.assertIn('# Keyboard layout', module.patch(text, remove=True))

    def test_comments_quotes_and_trailing_commas(self):
        text = '''[bar.default] # panel
    start = [
        'clock', # keep this ]
        "some]widget",
    ] # end
'''
        installed = module.patch(text)
        self.assertIn("'clock', # keep this ]", installed)
        self.assertIn('] # end', installed)
        self.assertEqual(module.patch(installed, remove=True), text)

    def test_unknown_layout_fails_without_overwriting(self):
        with self.assertRaises(ValueError):
            module.patch('[bar.left]\nstart=[]\n[bar.right]\nstart=[]\n')
        with self.assertRaises(ValueError):
            module.placement(tomllib.loads(CONFIG), 'missing')
        with self.assertRaises(ValueError):
            module.placement(tomllib.loads(CONFIG), 'default', 'end')
        with self.assertRaises(ValueError):
            module.patch(CONFIG+'\n[widget.mouse_charge]\ntype="clock"\n')

if __name__ == '__main__':
    unittest.main()
