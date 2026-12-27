//! The shell runner: event loop + Wayland + GPU + reactive redraws.

mod keys; // key repeat
mod render; // drawing dirty surfaces
mod shell; // `Shell` and `Frame`
mod state; // what the event loop owns, and dispatching Wayland events
mod surfaces; // `per_output` and `surface_when` surfaces

use std::any::{Any, TypeId};
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use calloop::{EventLoop, EventSource, RegistrationToken};
use shellous_gfx::{Gpu, GpuOptions};
use shellous_reactive::{ReadSignal, Signal, batch};
use shellous_service::Service;
use shellous_ui::View;
use shellous_wayland::{
    IntoSurfaceConfig, LayerConfigBuilder, OutputInfo, SurfaceConfig, SurfaceId, Wayland,
    WaylandError, WaylandEvent,
};
use slotmap::SecondaryMap;

pub use shell::{Frame, Shell};

use crate::action::Actions;
use crate::error::{BoxError, Error};
use keys::KeyRepeat;
use state::State;
use surfaces::{PerOutput, Toggled, ToggledSurface};

type EventFn<D> = Box<dyn FnMut(&mut Shell, &mut D, WaylandEvent) -> Result<(), BoxError>>;
type DrawFn<D> = Box<dyn FnMut(&mut Frame<'_>, &mut D) -> Result<(), BoxError>>;
type MountFn = Box<dyn Fn(&mut Shell, SurfaceId, ReadSignal<OutputInfo>) -> Result<(), Error>>;
type ConfigFn = Box<dyn Fn() -> Result<SurfaceConfig, WaylandError>>;
type MountViewFn = Box<dyn Fn(&mut Shell, SurfaceId) -> Result<(), Error>>;

/// Surfaces that need drawing. Filled by view invalidations and observer
/// callbacks (inside reactive flushes), drained before rendering.
type RedrawQueue = Rc<RefCell<Vec<SurfaceId>>>;

/// A running shell: owns the event loop, the Wayland connection, the GPU and
/// your state `D`.
///
/// Each loop iteration: sources update state (signal writes are batched, so
/// effects run once), then dirty surfaces are drawn. Surfaces are dirty after
/// a configure or scale change, after [`Shell::request_redraw`], when a
/// signal the last draw read changed, or on the frame after
/// [`Frame::animate`].
pub struct App<D: 'static = ()> {
    event_loop: EventLoop<'static, State<D>>,
    /// Handles of started services, by service type.
    services: RefCell<HashMap<TypeId, Box<dyn Any>>>,
    state: State<D>,
}

impl App {
    /// Connects to the compositor and sets up the GPU.
    ///
    /// For shells that keep their state in signals, which is the normal case.
    /// Call this before starting other threads (see [`App::with_data`]).
    pub fn new() -> Result<Self, Error> {
        Self::with_data(())
    }
}

impl<D: 'static> App<D> {
    /// Like [`App::new`], but also owns `data`, which [`App::on_event`],
    /// [`App::on_draw`] and [`App::insert_source`] callbacks receive as `&mut D`,
    /// and which [`App::run`] returns.
    ///
    /// Use it for state that should not be reactive: GL handles, large or
    /// fast-changing buffers. Changes to it are not tracked, so call
    /// [`Shell::request_redraw`] yourself.
    ///
    /// Call this before starting other threads: on hybrid-GPU systems it
    /// selects the EGL vendor through an environment variable.
    pub fn with_data(data: D) -> Result<Self, Error> {
        let event_loop = EventLoop::try_new()?;

        // Background tasks deliver their results through this loop.
        crate::task::install(&event_loop.handle())?;
        // Timers (`timeout`, `interval`) are added to this loop.
        crate::timer::install(&event_loop.handle());

        let wayland = Wayland::connect()?;
        let options = GpuOptions { main_device: wayland.main_device(), ..GpuOptions::default() };
        // SAFETY: `Shell` drops `gpu` before `wayland`. The caller is told to
        // run this before spawning threads.
        let gpu = unsafe { Gpu::with_options(&wayland, options) }?;

        event_loop
            .handle()
            .insert_source(wayland.event_source(), |(), _, state: &mut State<D>| {
                state.handle_wayland()
            })
            .map_err(|e| e.error)?;

        let shell = Shell {
            slots: SecondaryMap::new(),
            gpu,
            wayland,
            redraws: Rc::default(),
            signal: event_loop.get_signal(),
        };
        let state = State {
            shell,
            data,
            on_event: None,
            on_draw: None,
            per_output: Vec::new(),
            toggled: Toggled::default(),
            actions: Actions::new(),
            handle: event_loop.handle(),
            repeat: KeyRepeat::default(),
        };
        Ok(Self { event_loop, services: RefCell::default(), state })
    }

    /// Called for every Wayland event, after the shell handled its part
    /// (GPU buffer sizing, frame pacing). Errors are logged.
    pub fn on_event(
        mut self,
        f: impl FnMut(&mut Shell, &mut D, WaylandEvent) -> Result<(), BoxError> + 'static,
    ) -> Self {
        self.state.on_event = Some(Box::new(f));
        self
    }

    /// Gives every output its own layer surface showing `view`.
    ///
    /// When an output appears, a surface is created from `config` (its
    /// output is set for you) and `view` is mounted with the output's info
    /// as a signal, which follows mode or scale changes. When the output
    /// goes away, or the compositor closes the surface, both are destroyed.
    ///
    /// Call it once per kind of surface: a bar and a wallpaper on every
    /// output are two calls.
    ///
    /// ```no_run
    /// # use shellous::{App, Layer, LayerAnchor, LayerConfig, Rgba, Size, rect};
    /// App::new()?
    ///     .per_output(
    ///         |_| LayerConfig::builder("bar").layer(Layer::Top).anchor(LayerAnchor::HORIZONTAL | LayerAnchor::TOP).size(Size::new(0, 32)),
    ///         |_output| rect().background(Rgba::hex(0x1e1e2eff)),
    ///     )
    ///     .run()?;
    /// # Ok::<(), shellous::Error>(())
    /// ```
    pub fn per_output<V: View>(
        mut self,
        config: impl Fn(&OutputInfo) -> LayerConfigBuilder + 'static,
        view: impl Fn(ReadSignal<OutputInfo>) -> V + 'static,
    ) -> Self {
        let view = Rc::new(view);
        let mount: MountFn = Box::new(move |shell, id, info| {
            let view = Rc::clone(&view);
            shell.mount(id, move || view(info))
        });
        self.state.per_output.push(PerOutput {
            config: Box::new(config),
            mount,
            surfaces: HashMap::new(),
        });
        self
    }

    /// A surface that exists while `open` is true: launchers, popups,
    /// switchers, menus.
    ///
    /// When `open` turns true, a surface is created from `config` and `view`
    /// is built on it. When it turns false, the view is disposed (its
    /// signals, effects and background tasks with it) and the surface and
    /// its GPU buffer are destroyed, so a closed popup costs no memory.
    /// Anything that should outlive a close, like a selection, belongs in
    /// signals created outside `view`.
    ///
    /// Anything can open or close it by writing `open`: a click or key
    /// handler (the view can close its own surface), a timer, a service. The
    /// change takes effect after the current handler returns. If the
    /// compositor closes the surface, `open` is set to false.
    ///
    /// `config` runs on every open, so it can pick the output then. A layer
    /// surface without an output goes where the compositor puts new
    /// surfaces, normally the focused output. Use
    /// [`KeyboardInteractivity::Exclusive`](crate::KeyboardInteractivity::Exclusive)
    /// for a popup that takes the keyboard while open: focus returns to the
    /// previous window when it closes.
    ///
    /// ```no_run
    /// # use shellous::{App, KeyboardInteractivity, Keysym, Layer, LayerConfig, Rgba, rect, signal};
    /// let open = signal(false);
    /// App::new()?
    ///     .surface_when(
    ///         open,
    ///         || LayerConfig::builder("popup").layer(Layer::Overlay).keyboard_interactivity(KeyboardInteractivity::Exclusive),
    ///         move || {
    ///             rect().size(400, 300).background(Rgba::hex(0x1e1e2eff)).on_key(move |key| {
    ///                 let close = key.is_down() && key.keysym == Keysym::Escape;
    ///                 if close {
    ///                     open.set(false);
    ///                 }
    ///                 close
    ///             })
    ///         },
    ///     )
    ///     .run()?;
    /// # Ok::<(), shellous::Error>(())
    /// ```
    pub fn surface_when<C: IntoSurfaceConfig, V: View>(
        mut self,
        open: Signal<bool>,
        config: impl Fn() -> C + 'static,
        view: impl Fn() -> V + 'static,
    ) -> Self {
        let view = Rc::new(view);
        let mount: MountViewFn = Box::new(move |shell, id| {
            let view = Rc::clone(&view);
            shell.mount(id, move || view())
        });
        let changed = Rc::clone(&self.state.toggled.changed);
        // Called now and on every change: the first sync sees the initial
        // value. Lives as long as `open`.
        open.subscribe(move |_| changed.set(true));
        self.state.toggled.entries.push(ToggledSurface {
            open,
            config: Box::new(move || config().into_surface_config()),
            mount,
            surface: None,
        });
        self
    }

    /// Offers an action the user can bind a key to in their compositor's
    /// config: `f` runs when it is triggered, with the arguments given.
    ///
    /// The shell never watches global input and picks no key. Actions are
    /// reached two ways:
    ///
    /// - On every compositor, through the `shellous` command (crate
    ///   `shellous-ipc`): `shellous msg wallpapers` runs `wallpapers` in each
    ///   running shell that offers it (`-i <app-id>` picks one shell), and
    ///   `shellous msg volume up` passes `["up"]`. Bind a key to run it:
    ///   ```text
    ///   Hyprland   hl.bind("SUPER + W", hl.dsp.exec_cmd("shellous msg wallpapers"))
    ///   Sway       bindsym $mod+w exec shellous msg wallpapers
    ///   niri       Mod+W { spawn "shellous" "msg" "wallpapers"; }
    ///   ```
    ///
    ///   `shellous list` shows the running shells and their actions.
    /// - Where the compositor has global shortcuts (Hyprland, with the
    ///   `hyprland` feature), each action is also one, `<app-id>:<action>`,
    ///   described by `description`. No process is started per press:
    ///   ```text
    ///   Hyprland   hl.bind("SUPER + W", hl.dsp.global("wallpaper:wallpapers"))
    ///   ```
    ///   Pressing runs `f` with no arguments; releasing does nothing.
    ///
    /// Names are 1-64 of `A-Z a-z 0-9 . _ -`, starting with a letter or
    /// digit. Signal writes in `f` are batched, and opening or closing a
    /// [`surface_when`](App::surface_when) surface from it works as from a
    /// handler.
    ///
    /// # Panics
    /// If `name` is not a valid name, or was already added.
    ///
    /// ```no_run
    /// # use shellous::{App, signal};
    /// let launcher = signal(false);
    /// App::new()?
    ///     .action("launcher", "Open or close the launcher", move |_| launcher.toggle())
    ///     .run()?;
    /// # Ok::<(), shellous::Error>(())
    /// ```
    pub fn action(
        mut self,
        name: &str,
        description: &str,
        f: impl FnMut(&[String]) + 'static,
    ) -> Self {
        self.state.actions.add(name, description, Box::new(f));
        self
    }

    /// Names this shell for [actions](App::action): `shellous msg -i <app-id>`
    /// and Hyprland's `<app-id>:<action>`. Defaults to the executable's name.
    ///
    /// Two running shells cannot share an app id: the second one logs a
    /// warning and offers no actions.
    ///
    /// # Panics
    /// If `app_id` is not a valid name (see [`App::action`]).
    pub fn app_id(mut self, app_id: impl Into<String>) -> Self {
        self.state.actions.set_app_id(app_id.into());
        self
    }

    /// Draws one surface. Called only when the surface is dirty. Errors are
    /// logged and the frame is presented as drawn.
    pub fn on_draw(
        mut self,
        f: impl FnMut(&mut Frame<'_>, &mut D) -> Result<(), BoxError> + 'static,
    ) -> Self {
        self.state.on_draw = Some(Box::new(f));
        self
    }

    /// Adds a calloop source (channel, fd, service socket). For timers, use
    /// [`timeout`](crate::timeout) and [`interval`](crate::interval). Signal
    /// writes in `callback` are batched.
    pub fn insert_source<S, F>(
        &self,
        source: S,
        mut callback: F,
    ) -> Result<RegistrationToken, Error>
    where
        S: EventSource + 'static,
        F: FnMut(S::Event, &mut S::Metadata, &mut Shell, &mut D) -> S::Ret + 'static,
    {
        self.event_loop
            .handle()
            .insert_source(source, move |event, meta, state: &mut State<D>| {
                batch(|| callback(event, meta, &mut state.shell, &mut state.data))
            })
            .map_err(|e| Error::Loop(e.error))
    }

    /// Starts a service and returns its handle: signals that stay live while
    /// the app runs, plus the service's requests.
    ///
    /// The service reads its current state now, so views built afterwards
    /// show real values on the first frame, and adds its event sources to
    /// the loop. Each service type starts once: later calls return the same
    /// handle and ignore the new value's settings.
    ///
    /// ```no_run
    /// # use shellous::{App, BatteryService, CompositorService, text};
    /// let app = App::new()?;
    /// let wm = app.service(CompositorService)?;
    /// let battery = app.service(BatteryService::default())?;
    /// let title = move || wm.active_window().with(|w| w.as_ref().map(|w| w.title.clone()).unwrap_or_default());
    /// let _label = text(title);
    /// let _level = text(move || format!("{}%", battery.percent().get()));
    /// # Ok::<(), shellous::Error>(())
    /// ```
    pub fn service<S: Service>(&self, service: S) -> Result<S::Handle, Error> {
        let id = TypeId::of::<S>();
        let started = self.services.borrow().get(&id).and_then(|h| h.downcast_ref().cloned());
        if let Some(handle) = started {
            return Ok(handle);
        }
        let handle = service
            .start(&self.event_loop.handle())
            .map_err(|e| Error::Service { name: S::NAME, source: Box::new(e) })?;
        self.services.borrow_mut().insert(id, Box::new(handle.clone()));
        Ok(handle)
    }

    pub fn shell(&mut self) -> &mut Shell {
        &mut self.state.shell
    }

    pub fn data(&mut self) -> &mut D {
        &mut self.state.data
    }

    /// Runs until [`Shell::stop`]. Blocks while there is nothing to do: no
    /// timeout, no polling.
    pub fn run(mut self) -> Result<D, Error> {
        let State { actions, shell, .. } = &mut self.state;
        actions.start(&self.event_loop.handle(), &mut shell.wayland);
        tracing::info!("entering event loop");
        self.event_loop.run(None, &mut self.state, State::render)?;
        tracing::info!("event loop stopped");
        Ok(self.state.data)
    }
}
