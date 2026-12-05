//! Named actions ([`App::action`](crate::App::action)): what the outside
//! world can ask a running shell to do. Reached through the shell's socket
//! (`shellous msg <action>`) on every compositor, and through the
//! compositor's global shortcuts where it has them (Hyprland).

use std::cell::RefCell;
use std::rc::Rc;

use calloop::LoopHandle;
use shellous_ipc::{IpcError, Reply, Request, Server};
use shellous_reactive::batch;
use shellous_wayland::{Wayland, WaylandEvent};

type ActionFn = Box<dyn FnMut(&[String])>;

struct Action {
    name: String,
    description: String,
    run: ActionFn,
}

/// The shell's actions, its app id, and the socket they are reached by.
pub(crate) struct Actions {
    app_id: String,
    /// Shared with the socket's handler, which runs from the loop.
    list: Rc<RefCell<Vec<Action>>>,
    /// Dropped with the app: the socket file goes with it.
    server: Option<Server>,
    /// The actions were offered (socket, shortcuts). Not when another
    /// shell with the same app id runs.
    offered: bool,
}

impl Actions {
    pub(crate) fn new() -> Self {
        Self {
            app_id: shellous_ipc::default_app_id(),
            list: Rc::default(),
            server: None,
            offered: false,
        }
    }

    /// # Panics
    /// If `app_id` is not a valid name.
    pub(crate) fn set_app_id(&mut self, app_id: String) {
        if let Err(error) = shellous_ipc::validate_name(&app_id) {
            panic!("App::app_id: {error}");
        }
        self.app_id = app_id;
    }

    /// # Panics
    /// If `name` is not a valid name or is taken.
    pub(crate) fn add(&mut self, name: &str, description: &str, run: ActionFn) {
        if let Err(error) = shellous_ipc::validate_name(name) {
            panic!("App::action: {error}");
        }
        let mut list = self.list.borrow_mut();
        assert!(list.iter().all(|a| a.name != name), "App::action: '{name}' is added twice");
        // One line in `shellous list`.
        let description = description.replace(['\n', '\t'], " ");
        list.push(Action { name: name.to_owned(), description, run });
    }

    /// Opens the socket and registers the global shortcuts. Nothing to do
    /// without actions. Problems are logged: the shell runs without them.
    pub(crate) fn start<D: 'static>(
        &mut self,
        handle: &LoopHandle<'static, D>,
        wayland: &mut Wayland,
    ) {
        let names: Vec<String> = self.list.borrow().iter().map(|a| a.name.clone()).collect();
        if names.is_empty() {
            return;
        }
        let list = Rc::clone(&self.list);
        let bound = shellous_ipc::socket_path(&self.app_id).and_then(|path| {
            Server::bind(handle, &path, move |request, _: &mut D| answer(&list, request))
        });
        match bound {
            Ok(server) => self.server = Some(server),
            Err(IpcError::Taken(_)) => {
                // Registering the same global shortcuts as the shell already
                // running would get this one disconnected.
                tracing::warn!(
                    app_id = self.app_id,
                    "another shell with this app id is running: this one offers no actions. Give it its own \
                     with App::app_id"
                );
                return;
            }
            Err(error) => {
                tracing::warn!(%error, "actions cannot be reached through `shellous msg`")
            }
        }

        self.offered = true;
        let mut shortcuts = false;
        for action in self.list.borrow().iter() {
            shortcuts |=
                wayland.register_global_shortcut(&self.app_id, &action.name, &action.description);
        }
        let actions = names.join(", ");
        if shortcuts {
            tracing::info!(
                app_id = self.app_id,
                actions,
                "actions ready: bind keys to `shellous msg <action>`, or to Hyprland's `global` dispatcher with \
                 `{}:<action>`",
                self.app_id
            );
        } else {
            tracing::info!(
                app_id = self.app_id,
                actions,
                "actions ready: bind keys to `shellous msg <action>`"
            );
        }
    }

    /// Runs the action of a global shortcut that was pressed. Releases are
    /// ignored.
    pub(crate) fn handle_event(&self, event: &WaylandEvent) {
        if let WaylandEvent::GlobalShortcut { app_id, id, pressed: true } = event
            && *app_id == self.app_id
            && self.offered
        {
            run(&self.list, id, &[]);
        }
    }
}

/// Answers one socket request.
fn answer(list: &RefCell<Vec<Action>>, request: Request) -> Reply {
    match request {
        Request::List => {
            let list = list.borrow();
            Reply::Ok(list.iter().map(|a| format!("{}\t{}\n", a.name, a.description)).collect())
        }
        Request::Run { action, args } => {
            if run(list, &action, &args) {
                Reply::Ok(String::new())
            } else {
                Reply::Unknown
            }
        }
    }
}

/// Runs action `name`; false if there is none. Its signal writes are
/// batched.
fn run(list: &RefCell<Vec<Action>>, name: &str, args: &[String]) -> bool {
    let mut list = list.borrow_mut();
    let Some(action) = list.iter_mut().find(|a| a.name == name) else { return false };
    tracing::debug!(action = name, ?args, "running action");
    batch(|| (action.run)(args));
    true
}
