//! GTK widgets stay on the main thread. All probes and actions send results back here.
use super::*;
use gtk::{gdk, gio, glib, prelude::*};
use power::Op;
use std::sync::mpsc::{channel, Receiver, Sender};
use vte4::prelude::*;
mod view;

enum UpdateState {
    Idle,
    Working(&'static str),
    Available(update::Plan),
    Notice(String),
}
enum Event {
    CheckUpdate,
    InstallUpdate,
    DismissUpdate,
    UpdateResult(UpdateState),
    More,
    Map,
    Select(String),
    Step(isize),
    Refresh,
    Back,
    Quit,
    Exit,
    Open,
    Ended(String, String),
    Ask(Op),
    Cancel,
    Run(String, Op, Zeroizing<String>),
    Done(String, Op, String),
    Details(String, u64, Value),
}
struct Ui {
    window: gtk::ApplicationWindow,
    tx: Sender<Event>,
    folder: PathBuf,
    data: Snapshot,
    cfg: Config,
    selected: String,
    details: Value,
    sessions: BTreeMap<String, vte4::Terminal>,
    terminal: bool,
    pending: Option<Op>,
    busy: BTreeSet<String>,
    messages: BTreeMap<String, String>,
    quitting: bool,
    update: UpdateState,
    stale: bool,
    size: (i32, i32),
    page: usize,
    css: gtk::CssProvider,
}
fn button(text: &str, tx: &Sender<Event>, event: impl Fn() -> Event + 'static) -> gtk::Button {
    let b = gtk::Button::with_label(text);
    let tx = tx.clone();
    b.set_cursor_from_name(Some("pointer"));
    b.connect_clicked(move |_| {
        let _ = tx.send(event());
    });
    b
}
fn scroll(w: &impl IsA<gtk::Widget>) -> gtk::ScrolledWindow {
    gtk::ScrolledWindow::builder()
        .child(w)
        .vexpand(true)
        .hscrollbar_policy(gtk::PolicyType::Never)
        .build()
}
fn snapshot(folder: &Path) -> Result<Snapshot> {
    let s: Snapshot = serde_json::from_slice(
        &fs::read(folder.join("status.json")).context("Start labencio wallpaper first")?,
    )?;
    ensure!(!s.devices.is_empty(), "No devices");
    let mut s = s;
    s.devices.sort_by_key(|d| match d.kind {
        Kind::Local => 0,
        Kind::Host => 1,
        _ => 2,
    });
    Ok(s)
}
fn expired(s: &Snapshot) -> bool {
    now().abs_diff(s.at) > s.refresh.saturating_mul(2).max(40)
}
impl Ui {
    fn device(&self) -> Option<&Device> {
        self.data.devices.iter().find(|d| d.name == self.selected)
    }
    fn fresh(&self, d: &Device) -> bool {
        !expired(&self.data) && (d.kind == Kind::Local || self.data.online)
    }
    fn request(&self) {
        let _ = fs::write(self.folder.join("refresh"), b"");
    }
    fn sample(&self) {
        let Some(d) = self
            .device()
            .filter(|d| self.fresh(d) && (d.kind == Kind::Local || d.kind == Kind::Host && d.ssh))
        else {
            return;
        };
        let tx = self.tx.clone();
        let name = d.name.clone();
        let at = self.data.at;
        let local = d.kind == Kind::Local;
        thread::spawn(move || {
            let result = read_config(false).and_then(|cfg| {
                metrics::sample(&cfg, if local { None } else { Some(&name) }, true)
            });
            let _ = tx.send(Event::Details(name, at, result.unwrap_or_default()));
        });
    }
    fn open(&mut self) -> Result<()> {
        if self.sessions.contains_key(&self.selected) {
            self.terminal = true;
            return Ok(());
        }
        let d = self.device().context("Select a host")?;
        ensure!(d.ssh && self.fresh(d), "SSH is not verified");
        let cfg = read_config(false)?;
        ensure!(
            local_route(cfg.net()?, &settings()?).is_some(),
            "Lab route unavailable"
        );
        let mut c = power::ssh_command(&cfg, d)?;
        c.arg(if d.kind == Kind::Router {
            draw::ip(d)
        } else {
            d.name.clone()
        });
        let mut argv = vec!["ssh"];
        argv.extend(c.get_args().map(|v| v.to_str().unwrap()));
        let t = vte4::Terminal::new();
        t.set_hexpand(true);
        t.set_vexpand(true);
        t.set_font(Some(&gtk::pango::FontDescription::from_string(
            "DejaVu Sans Mono 12",
        )));
        t.set_color_background(&gdk::RGBA::parse("#071013")?);
        t.set_color_foreground(&gdk::RGBA::parse("#eaf2f4")?);
        t.set_color_cursor(Some(&gdk::RGBA::parse("#76f5bc")?));
        t.set_scrollback_lines(20000);
        let name = d.name.clone();
        let tx = self.tx.clone();
        t.connect_child_exited(move |_, _| {
            let _ = tx.send(Event::Ended(name.clone(), "SSH session ended".into()));
        });
        let name = d.name.clone();
        let tx = self.tx.clone();
        t.spawn_async(
            vte4::PtyFlags::empty(),
            None,
            &argv,
            &[],
            glib::SpawnFlags::SEARCH_PATH,
            || {},
            -1,
            None::<&gio::Cancellable>,
            move |r| {
                if let Err(e) = r {
                    let _ = tx.send(Event::Ended(name, e.to_string()));
                }
            },
        );
        self.sessions.insert(self.selected.clone(), t);
        self.terminal = true;
        Ok(())
    }
    fn select(&mut self, name: String) {
        self.page = 0;
        self.selected = name;
        self.pending = None;
        self.terminal = false;
        self.details = Value::Null;
        self.sample();
    }
    fn handle(&mut self, event: Event) -> bool {
        use Event::*;
        match event {
            CheckUpdate | InstallUpdate => {
                if !self.busy.is_empty() {
                    return false;
                }
                let plan = match (&self.update, event) {
                    (UpdateState::Idle, CheckUpdate) => None,
                    (UpdateState::Available(p), InstallUpdate) => Some(p.clone()),
                    _ => return false,
                };
                self.update = UpdateState::Working(if plan.is_some() {
                    "Installing…"
                } else {
                    "Checking…"
                });
                let tx = self.tx.clone();
                thread::spawn(move || {
                    let result = if let Some(plan) = plan {
                        update::install(&plan).map(UpdateState::Notice)
                    } else {
                        update::check().map(|plan| match plan {
                            Some(plan) => UpdateState::Available(plan),
                            None => UpdateState::Notice(format!(
                                "Labencio {} is up to date.",
                                env!("CARGO_PKG_VERSION")
                            )),
                        })
                    };
                    let state = result
                        .unwrap_or_else(|e| UpdateState::Notice(format!("Update failed. {e}")));
                    let _ = tx.send(UpdateResult(state));
                });
            }
            UpdateResult(state) => {
                self.update = state;
                return self.device().is_none();
            }
            DismissUpdate => {
                if !matches!(self.update, UpdateState::Working(_)) {
                    self.update = UpdateState::Idle
                }
            }
            More => self.page += 1,
            Map => self.select(String::new()),
            Select(name) => self.select(name),
            Step(delta) => {
                if self.terminal || self.pending.is_some() {
                    return false;
                }
                let ds = &self.data.devices;
                let i = ds
                    .iter()
                    .position(|d| d.name == self.selected)
                    .map(|i| (i as isize + delta).rem_euclid(ds.len() as isize) as usize)
                    .unwrap_or(0);
                self.select(ds[i].name.clone())
            }
            Refresh => {
                self.request();
                return false;
            }
            Quit => {
                if !self.busy.is_empty() || matches!(self.update, UpdateState::Working(_)) {
                    return false;
                }
                if self.sessions.is_empty() {
                    self.window.application().unwrap().quit()
                } else {
                    self.quitting = true
                }
            }
            Exit => self.window.application().unwrap().quit(),
            Cancel => {
                self.pending = None;
                self.quitting = false
            }
            Back => {
                if self.pending.is_some() || self.quitting {
                    self.pending = None;
                    self.quitting = false
                } else if self.terminal {
                    self.terminal = false;
                    self.sample()
                } else if !self.selected.is_empty() {
                    self.select(String::new())
                } else {
                    return self.handle(Quit);
                }
            }
            Open => {
                if let Err(e) = self.open() {
                    self.messages.insert(self.selected.clone(), e.to_string());
                }
            }
            Ended(name, msg) => {
                self.sessions.remove(&name);
                self.messages.insert(name.clone(), msg);
                if self.selected != name {
                    return false;
                }
                self.terminal = false;
            }
            Ask(op) => self.pending = Some(op),
            Run(target, op, secret) => {
                if matches!(self.update, UpdateState::Working(_)) {
                    return false;
                }
                if target != self.selected {
                    return false;
                }
                if op != Op::Wake && self.pending != Some(op) {
                    return false;
                }
                self.pending = None;
                let Some(d) = self.device().filter(|d| self.fresh(d)).cloned() else {
                    return true;
                };
                if !self.busy.insert(d.name.clone()) {
                    return false;
                }
                self.messages.remove(&d.name);
                let tx = self.tx.clone();
                thread::spawn(move || {
                    let result = power::execute(&d, op, secret);
                    let _ = tx.send(Done(
                        d.name,
                        op,
                        result.err().map(|e| e.to_string()).unwrap_or_default(),
                    ));
                });
            }
            Done(name, op, error) => {
                self.busy.remove(&name);
                self.request();
                if error.is_empty() {
                    if let Some(d) = self.data.devices.iter_mut().find(|d| d.name == name) {
                        d.ssh = op == Op::Wake;
                    }
                    self.messages.insert(
                        name.clone(),
                        format!("{} completed. Updating status…", op.title()),
                    );
                } else {
                    self.messages.insert(name.clone(), error);
                }
                return name == self.selected && !self.terminal;
            }
            Details(name, at, details) => {
                if name != self.selected || at != self.data.at {
                    return false;
                }
                self.details = details;
                return !self.terminal && self.pending.is_none();
            }
        }
        true
    }
    fn tick(&mut self, rx: &Receiver<Event>, last: &mut Instant) {
        let size = (self.window.width(), self.window.height());
        let mut changed = size != self.size && size.0 > 0 && size.1 > 0 && self.pending.is_none();
        if changed {
            self.size = size;
        }
        while let Ok(event) = rx.try_recv() {
            changed |= self.handle(event)
        }
        if last.elapsed() >= Duration::from_secs(1) && self.pending.is_none() {
            *last = Instant::now();
            if let Ok(data) = snapshot(&self.folder) {
                if data.at != self.data.at {
                    self.data = data;
                    if let Ok(cfg) = read_config(false) {
                        self.cfg = cfg
                    }
                    self.messages
                        .retain(|_, msg| !msg.ends_with("Updating status…"));
                    if !self.terminal {
                        self.details = Value::Null;
                        self.sample();
                        changed = true
                    }
                }
            }
            let stale = expired(&self.data);
            if self.stale != stale {
                self.stale = stale;
                changed |= !self.terminal
            }
        }
        if changed {
            self.show()
        }
    }
}

fn start(app: &gtk::Application, test: bool) -> Result<()> {
    let folder = runtime()?;
    let data = snapshot(&folder)?;
    let cfg = read_config(false)?;
    let css = gtk::CssProvider::new();
    css.load_from_data(include_str!("app.css"));
    gtk::style_context_add_provider_for_display(
        &gdk::Display::default().context("No display")?,
        &css,
        gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
    );
    let window = gtk::ApplicationWindow::builder()
        .application(app)
        .default_width(1200)
        .default_height(750)
        .title("Labencio")
        .build();
    let (tx, rx) = channel();
    let stale = expired(&data);
    let mut ui = Ui {
        window: window.clone(),
        tx: tx.clone(),
        folder,
        data,
        cfg,
        selected: String::new(),
        details: Value::Null,
        sessions: BTreeMap::new(),
        terminal: false,
        pending: None,
        busy: BTreeSet::new(),
        messages: BTreeMap::new(),
        quitting: false,
        update: UpdateState::Idle,
        stale,
        css,
        size: (1440, 900),
        page: 0,
    };
    ui.show();
    if test {
        for i in 0..ui.data.devices.len() {
            ui.selected = ui.data.devices[i].name.clone();
            ui.show()
        }
        ui.pending = Some(Op::Shutdown);
        ui.show();
        ui.pending = None;
        ui.sessions
            .insert(ui.selected.clone(), vte4::Terminal::new());
        ui.terminal = true;
        ui.show();
        ui.terminal = false;
        ui.show();
        window.destroy();
        return Ok(());
    }
    let keys = gtk::EventControllerKey::new();
    keys.set_propagation_phase(gtk::PropagationPhase::Capture);
    let events = tx.clone();
    keys.connect_key_pressed(move |keys, key, _, mods| {
        use glib::Propagation::*;
        let t = keys
            .widget()
            .and_then(|w| w.downcast::<gtk::ApplicationWindow>().ok())
            .and_then(|w| gtk::prelude::GtkWindowExt::focus(&w))
            .and_then(|w| w.downcast::<vte4::Terminal>().ok());
        let chord = mods.contains(gdk::ModifierType::CONTROL_MASK | gdk::ModifierType::SHIFT_MASK);
        let event = if chord && key == gdk::Key::D {
            Event::Back
        } else if let Some(t) = t {
            if chord && key == gdk::Key::C {
                t.copy_clipboard_format(vte4::Format::Text)
            } else if chord && key == gdk::Key::V {
                t.paste_clipboard()
            } else {
                return Proceed;
            }
            return Stop;
        } else {
            match key {
                gdk::Key::Escape => Event::Back,
                gdk::Key::Up => Event::Step(-1),
                gdk::Key::Down => Event::Step(1),
                gdk::Key::F5 => Event::Refresh,
                _ => return Proceed,
            }
        };
        let _ = events.send(event);
        Stop
    });
    window.add_controller(keys);
    window.connect_close_request(move |_| {
        let _ = tx.send(Event::Quit);
        glib::Propagation::Stop
    });
    window.fullscreen();
    window.present();
    let mut last = Instant::now();
    glib::timeout_add_local(Duration::from_millis(60), move || {
        ui.tick(&rx, &mut last);
        glib::ControlFlow::Continue
    });
    Ok(())
}
pub fn run(args: &[String]) -> Result<()> {
    ensure!(
        args.is_empty() || args == ["--test"],
        "Usage: labencio desktop [--test]"
    );
    let test = !args.is_empty();
    let app = gtk::Application::builder()
        .application_id("org.labencio.Map")
        .flags(if test {
            gio::ApplicationFlags::NON_UNIQUE
        } else {
            gio::ApplicationFlags::empty()
        })
        .build();
    let error = std::rc::Rc::new(std::cell::RefCell::new(None));
    let failed = error.clone();
    app.connect_activate(move |a| {
        if let Some(window) = a.active_window() {
            window.present()
        } else if let Err(e) = start(a, test) {
            failed.replace(Some(e));
            a.quit()
        }
    });
    let code = app.run_with_args(&["labencio"]);
    if let Some(e) = error.take() {
        return Err(e);
    }
    ensure!(
        code == glib::ExitCode::SUCCESS,
        "Dashboard exited with an error"
    );
    Ok(())
}
