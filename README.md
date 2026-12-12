# Maya Charge

Read the battery level of a LAMZU Maya on Linux, from the terminal or the Noctalia bar.

![Widget examples: 87% on battery, 42% charging, 15% low and offline](docs/indicator.svg)

Hover for voltage and charging status. Click to refresh. The widget uses your
theme’s warning color at 20% or less. A dash means no reading, not an empty battery.

The reader talks to the **LAMZU Pro 1K receiver** (`3554:f50d`) via `hidraw`.
It also looks for `3554:f50f` over USB, but cable mode is untested. Maya X and
other receivers are not supported.

## Install with Noctalia

You’ll need Rust with Cargo, Python 3.11+, udev and a running Noctalia 5.3+
session. Run the installer as your regular user:

```sh
git clone https://github.com/z1k1z/maya-charge.git
cd maya-charge
bash install.sh
```

Run the same script after `git pull` to update. Only the udev rule needs
`sudo`, and only when it changes. The plugin starts with Noctalia. One reader
checks the mouse every five seconds across all monitors; there’s no extra daemon.

### Bar placement

The installer uses `[bar.default]` or the only bar in `config.toml`. It picks
the first available list in this order: `start`, `end`, `center`. It inserts
the widget after `group:g1` if present, otherwise at the end of the list.
Updates leave an existing widget in place.

To choose a different position on first install, use the bar name from your config:

```sh
bash install.sh --preview --bar laptop --section end
bash install.sh --bar laptop --section end
```

`--preview` writes proposed files to `target/noctalia-preview/` without building,
installing or changing your settings. Noctalia may warn about the local widget
type during validation. The installer backs up each changed file beside the original.
If you manage your config through symlinks, apply the preview changes manually.

## Terminal

The installer puts `mouse-charge` in `~/.local/bin`. For a **CLI-only** install,
run these commands from the repository instead. No Python or Noctalia required.

```sh
cargo install --locked --path . --root "$HOME/.local"
sudo install -m 0644 udev/70-lamzu-maya-battery.rules /etc/udev/rules.d/
sudo udevadm control --reload-rules
```

Reconnect the receiver, wake the mouse and try:

```sh
mouse-charge              # battery level, charging state and voltage
mouse-charge --percent    # a number from 0 to 100, without the % sign
mouse-charge --json       # readings and widget fields
mouse-charge --diagnose   # HID interface selection and connection errors
```

`--json` always prints an object for a device query. Read `status` before
using `percent`, `charging` or `millivolts`. All three are `null` when the
status is `offline` (the receiver reports no mouse) or `error` (the query failed).

Exit codes: `0` for a reading or an offline mouse, `1` for a device error,
`2` for invalid arguments. `--percent` is stricter: if there’s no reading,
it exits `1` and leaves stdout empty.

If access is denied, reconnect the receiver after installing the rule. For a
timeout, wake the mouse and close any vendor software using the receiver.

## Uninstall

```sh
python3 scripts/configure.py --remove --apply
noctalia msg plugins disable local/mouse-charge
noctalia msg config-reload
```

Remove `~/.local/bin/mouse-charge` and the `noctalia/plugins/mouse-charge/`
directory under `$XDG_DATA_HOME` (normally `~/.local/share`). If nothing else
needs the rule, remove `/etc/udev/rules.d/70-lamzu-maya-battery.rules` and run
`sudo udevadm control --reload-rules`.

## Development

```sh
cargo fmt --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
python3 -m unittest discover -s tests -v
lua5.4 tests/plugin.lua
noctalia plugins lint noctalia
bash -n install.sh
```

The tests use a packet pipe and a mock Noctalia runtime. To measure a real
receiver, run `cargo build --release --locked` followed by
`python3 scripts/benchmark.py`. It samples the CLI 12 times at five-second
intervals. Check the status counts before interpreting the timings.

[CompX protocol](https://gist.github.com/Deamhan/a4cd8f7122510e3c301952313dc661e8) ·
[Noctalia plugin API](https://docs.noctalia.dev/noctalia/v5.3.0/plugins/development/runtime-api/) ·
[MIT license](LICENSE)
