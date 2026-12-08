<div align="center">

# shellous

**Build Wayland shells in Rust: bars, panels, docks, launchers, wallpapers and popups.**

[![crates.io](https://img.shields.io/crates/v/shellous.svg)](https://crates.io/crates/shellous)
[![docs.rs](https://img.shields.io/docsrs/shellous)](https://docs.rs/shellous)
[![license](https://img.shields.io/crates/l/shellous.svg)](LICENSE)

[Documentation](https://shellous.github.io) · [Quick start](https://shellous.github.io/start/quick-start/) · [Examples](#examples) · [API reference](https://docs.rs/shellous)

</div>

shellous talks to the compositor directly through layer-shell and draws with the GPU (EGL and OpenGL ES 3.0). You describe the UI with small builder functions bound to fine-grained reactive state. A view is built once; after that, a change to a signal updates exactly the props bound to it. When nothing changes, the process sleeps.

```rust
use shellous::{Align, Animate, App, Font, Layer, LayerAnchor, LayerConfig, Rgba, Size, rect, row, set_default_font, signal, spacer, text};

static FONT: &[u8] = include_bytes!("../assets/VioletSans-Regular.otf");

fn main() -> Result<(), Box<dyn std::error::Error>> {
    set_default_font(Font::from_static(FONT)?);

    App::new()?
        // One bar per monitor, now and when monitors are plugged in later.
        .per_output(
            |_output| {
                LayerConfig::builder("my-bar")
                    .layer(Layer::Top)
                    .anchor(LayerAnchor::HORIZONTAL | LayerAnchor::TOP)
                    .size(Size::new(0, 32))
                    .exclusive_zone(32)
            },
            // Runs once per monitor. The tree it builds is kept, not rebuilt.
            |_output| {
                let hovered = signal(false);
                row()
                    .padding((12, 0))
                    .align(Align::Center)
                    .background(Rgba::hex(0x1e1e2eff))
                    .child(text("hello, shell").font_size(13).color(Rgba::hex(0xcdd6f4ff)))
                    .child(spacer())
                    .child(
                        // Springs wider when hovered; the frames in between
                        // never touch the reactive graph.
                        rect()
                            .size((move || if hovered.get() { 36 } else { 20 }).spring(), 20)
                            .radius(10)
                            .background(Rgba::hex(0x89b4faff))
                            .on_hover(move |h| hovered.set(h)),
                    )
            },
        )
        .run()?;
    Ok(())
}
```

## Why shellous

- **An idle shell never wakes up.** The event loop blocks with no timeout and no polling. A static surface requests no frames, and services wake on file descriptors (compositor sockets, kernel uevents), not timers.
- **Views are built once.** There is no virtual DOM, no rebuild and no diffing. Signals write straight into the retained node tree.
- **Each change costs what it touches.** Paint and transform changes patch one node's quads in place, and layout changes re-measure only along the path to the root. Damage is tracked per node: only the changed pixels are repainted (by buffer age, under a scissor) and sent to the compositor.
- **Animation stays out of the reactive graph.** A value says how it moves where it is defined, with `.spring()` or `.animate(motion::NORMAL)`. The in-between frames are stepped inside the tree.
- **Memory is a feature.** Fonts are parsed lazily, images are decoded at the size they are shown and leave the CPU once uploaded, a closed popup frees its surface and buffers, and worker threads exit when idle. On hybrid laptops, only the EGL driver of the GPU the compositor uses is loaded.
- **Compositor-neutral.** Layer surfaces work on Hyprland, Sway, river, niri, Wayfire, labwc and other wlroots-style compositors. The shell never watches global input or picks keys: it offers named actions, and you bind keys to them in your compositor's config.

## What's included

| Area | What you get |
| --- | --- |
| Surfaces | Layer surfaces per output, popups that exist while a signal is true, plain toplevel windows |
| UI | `row`, `column`, `zstack`, `rect`, `fillet`, `text`, `image`, `show`, `either`, `keyed`, `each` |
| Layout | A small flexbox-like engine: fixed, fill, fraction and fit sizes, padding, gap, align, justify |
| Reactivity | `signal`, `memo`, `effect`, owners and cleanups, batching, glitch-free updates |
| Animation | Springs and tweens on numbers, colors, radii and lengths; enter and exit transitions |
| Input | Click, hover, keyboard (xkb), wheel and kinetic touchpad scrolling, visibility callbacks |
| Text and images | Shaping and kerning (swash), a shared glyph atlas; JPEG, PNG and WebP decoded at display size |
| Background work | `spawn_blocking` and `resource` on a small worker pool, cancelled with their scope |
| Services | Compositor state (Hyprland backend), battery (sysfs + uevents) and clipboard history (data-control), as signals |
| IPC | A socket per shell and the `shellous msg` / `shellous list` command for key bindings |

## Getting started

```sh
cargo add shellous
```

You need:

- **Rust 1.88 or newer** (edition 2024).
- **A compositor with `zwlr_layer_shell_v1`** for bars and panels, and `ext-data-control-v1` or `zwlr_data_control_manager_v1` for the clipboard service.
- **System libraries:** `libwayland-client` (linked at build time, found with `pkg-config`), `libEGL.so.1` from glvnd with a Mesa or NVIDIA driver, and optionally `libxkbcommon.so.0` for keymaps. The last two are loaded at runtime.

| Distribution | Packages |
| --- | --- |
| Debian, Ubuntu | `libwayland-dev libegl1 libxkbcommon0 pkg-config` |
| Arch | `wayland libglvnd libxkbcommon pkgconf` |
| Fedora | `wayland-devel libglvnd-egl libxkbcommon pkgconf-pkg-config` |
| Nix | `nix develop` in this repository; see [Installation](https://shellous.github.io/start/installation/#nix) for your own flake |

shellous never looks up system fonts: load a font file or embed one with `include_bytes!`, as above. Text without a font is not drawn.

The [quick start](https://shellous.github.io/start/quick-start/) builds a bar with a live clock step by step.

### Cargo features

| Feature | Default | What it adds |
| --- | --- | --- |
| `logging` | yes | `shellous::logging::init()`, with levels from `SHELLOUS_LOG` (e.g. `SHELLOUS_LOG=debug`) |
| `battery` | yes | The battery service (`BatteryService`) |
| `clipboard` | yes | The clipboard history service (`ClipboardService`) |
| `hyprland` | yes | The Hyprland backend of the compositor service, and actions offered as Hyprland global shortcuts |

```toml
shellous = { version = "0.3", default-features = false }
```

### Binding keys to your shell

A shell offers actions with `App::action`. Install the command line tool once:

```sh
cargo install shellous-ipc   # installs the `shellous` binary
```

Then bind a key in your compositor's config, for example on Sway:

```text
bindsym $mod+w exec shellous msg wallpapers
```

On Hyprland (with the `hyprland` feature), each action is also a global shortcut, with no process started per press. See [Actions](https://shellous.github.io/ipc/actions/).

## Examples

```sh
cargo run --example bar        # workspaces, window title, clock and battery on every monitor
cargo run --example wallpaper  # wallpapers from ~/wallpapers, with a keyboard-driven picker
cargo run --example clipboard  # clipboard history in a popup, to copy something again
```

The bar, the wallpapers and the clipboard history are walked through in the [documentation](https://shellous.github.io/examples/bar/).

## Crates

`shellous` is a facade that re-exports what a shell normally needs. The pieces underneath can be used on their own:

| Crate | What it is |
| --- | --- |
| [`shellous-reactive`](https://docs.rs/shellous-reactive) | Signals, memos, effects, owners and batching |
| [`shellous-ui`](https://docs.rs/shellous-ui) | Views, the retained node tree, layout, animation, hit testing and damage |
| [`shellous-wayland`](https://docs.rs/shellous-wayland) | The Wayland client: surfaces, outputs, seats, input |
| [`shellous-gfx`](https://docs.rs/shellous-gfx) | EGL and OpenGL ES 3.0: one context, an instanced quad renderer, damage-aware presenting |
| [`shellous-text`](https://docs.rs/shellous-text) | Fonts, shaping and the glyph atlas |
| [`shellous-image`](https://docs.rs/shellous-image) | Image decoding and downscaling |
| [`shellous-service`](https://docs.rs/shellous-service) | The `Service` trait |
| [`shellous-compositor`](https://docs.rs/shellous-compositor) | Workspaces, monitors and the focused window, as signals |
| [`shellous-battery`](https://docs.rs/shellous-battery) | Battery state from sysfs and kernel uevents |
| [`shellous-clipboard`](https://docs.rs/shellous-clipboard) | Clipboard history through the data-control protocol |
| [`shellous-ipc`](https://docs.rs/shellous-ipc) | The per-shell socket and the `shellous` command |

How they fit together is described in [Architecture](https://shellous.github.io/architecture/overview/).

## Status

shellous is young: expect breaking changes between 0.x releases. Popups attached to a parent surface (`xdg_popup`) are not supported yet; use `App::surface_when` with a layer surface instead.

Bug reports and pull requests are welcome. Before sending a change, please run:

```sh
cargo clippy --workspace --all-targets
cargo test --workspace
```

## License

[MIT](LICENSE). The Violet Sans font used by the examples is not covered by this license: it is under the SIL Open Font License 1.1, see [`crates/shellous/examples/assets/VioletSans-LICENSE.txt`](crates/shellous/examples/assets/VioletSans-LICENSE.txt).
