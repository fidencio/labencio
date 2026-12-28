//! GTK widgets stay on the main thread. All probes and actions send results back here.
use super::*;
use gtk::{gdk, gio, glib, prelude::*};
use power::Op;
use std::sync::mpsc::{channel, Receiver, Sender};
use vte4::prelude::*;
type Panel = gtk::Box;

enum Event {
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
    stale: bool,
}
fn panel(horizontal: bool, spacing: i32) -> Panel {
    Panel::new(
        if horizontal {
            gtk::Orientation::Horizontal
        } else {
            gtk::Orientation::Vertical
        },
        spacing,
    )
}
fn label(text: &str, class: &str) -> gtk::Label {
    let l = gtk::Label::new(Some(text));
    l.add_css_class(class);
    l.set_xalign(0.);
    l.set_wrap(true);
    l.set_wrap_mode(gtk::pango::WrapMode::WordChar);
    l
}
fn button(text: &str, tx: &Sender<Event>, event: impl Fn() -> Event + 'static) -> gtk::Button {
    let b = gtk::Button::with_label(text);
    let tx = tx.clone();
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
    Ok(s)
}
fn expired(s: &Snapshot) -> bool {
    now().abs_diff(s.at) > s.refresh.saturating_mul(2).max(40)
}
fn status(d: &Device) -> &'static str {
    if d.kind == Kind::Local {
        "Local"
    } else if d.ssh {
        "SSH verified"
    } else if d.amt {
        "AMT responding"
    } else {
        match d.ping {
            Some(true) => "Ping reply",
            Some(false) => "No ping reply",
            None => "Unknown",
        }
    }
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
    fn map(&self) -> gtk::Picture {
        let pic = gtk::Picture::for_filename(self.folder.join("high.png"));
        pic.set_vexpand(true);
        pic.set_hexpand(true);
        let click = gtk::GestureClick::new();
        let tx = self.tx.clone();
        let hits = self
            .data
            .devices
            .iter()
            .filter_map(|d| Some((d.rect?, d.name.clone())))
            .collect::<Vec<_>>();
        click.connect_released(move |g, _, x, y| {
            let Some(w) = g.widget() else { return };
            let (width, height) = (w.width() as f64, w.height() as f64);
            let scale = (width / 3072.).min(height / 1920.);
            let (x, y) = (
                ((x - width / 2.) / scale + 1536.) as i32,
                ((y - height / 2.) / scale + 960.) as i32,
            );
            for ([a, b, c, e], name) in &hits {
                if (*a..=*c).contains(&x) && (*b..=*e).contains(&y) {
                    let _ = tx.send(Event::Select(name.clone()));
                    break;
                }
            }
        });
        pic.add_controller(click);
        pic
    }
    fn controls(&self, d: &Device) -> Panel {
        let bar = panel(true, 10);
        let tx = &self.tx;
        if self.busy.contains(&d.name) {
            bar.append(&label("Working…", "accent"));
            return bar;
        }
        if let Some(op) = self.pending {
            bar.append(&label(&format!("{} {}?", op.title(), d.name), "warning"));
            let entry = gtk::PasswordEntry::new();
            if power::needs_input(d, &self.cfg, op) {
                bar.append(&label(
                    if op.hardware() {
                        "AMT password"
                    } else {
                        "sudo password"
                    },
                    "muted",
                ));
                bar.append(&entry);
                let e = entry.clone();
                glib::idle_add_local_once(move || {
                    e.grab_focus();
                });
            }
            let target = d.name.clone();
            let confirm = button("Confirm", tx, move || {
                let secret = Zeroizing::new(entry.text().to_string());
                entry.set_text("");
                Event::Run(target.clone(), op, secret)
            });
            confirm.add_css_class("danger");
            if let Some(entry) = bar
                .last_child()
                .and_then(|w| w.downcast::<gtk::PasswordEntry>().ok())
            {
                let b = confirm.downgrade();
                entry.connect_activate(move |_| {
                    if let Some(b) = b.upgrade() {
                        b.emit_clicked()
                    }
                });
            }
            bar.append(&confirm);
            bar.append(&button("Cancel", tx, || Event::Cancel));
            return bar;
        }
        let resume = self.sessions.contains_key(&d.name);
        let b = button(if resume { "Resume SSH" } else { "Open SSH" }, tx, || {
            Event::Open
        });
        b.set_sensitive(resume || self.fresh(d) && d.ssh);
        b.add_css_class("active");
        bar.append(&b);
        for op in power::options(d, &self.cfg) {
            let target = d.name.clone();
            let b = button(op.title(), tx, move || {
                if op == Op::Wake {
                    Event::Run(target.clone(), op, Zeroizing::new(String::new()))
                } else {
                    Event::Ask(op)
                }
            });
            b.set_sensitive(self.fresh(d) && !(op == Op::Wake && d.ssh));
            if op.hardware() {
                b.add_css_class("danger")
            }
            bar.append(&b)
        }
        bar
    }
    fn detail(&self, d: &Device) -> Panel {
        let col = panel(false, 16);
        col.set_hexpand(true);
        col.append(&label(&d.name, "title"));
        let port = d.port.map(|p| format!("P{p}")).unwrap_or_default();
        let summary = [
            draw::ip(d),
            status(d).into(),
            d.switch.clone(),
            port,
            d.role.clone(),
            d.mac.clone(),
        ]
        .into_iter()
        .filter(|x| !x.is_empty())
        .collect::<Vec<_>>()
        .join("   ·   ");
        col.append(&label(&summary, "accent"));
        col.append(&self.controls(d));
        if let Some(message) = self.messages.get(&d.name) {
            col.append(&label(message, "warning"))
        }
        let r = &d.reading;
        let hw = [&d.model, &d.ram, &d.drives]
            .into_iter()
            .filter(|x| !x.is_empty())
            .map(String::as_str)
            .collect::<Vec<_>>()
            .join("   ·   ");
        if !hw.is_empty() {
            col.append(&label(&hw, "body"))
        }
        if d.runner {
            col.append(&label(
                &format!("CI runner   {}", r["runner"].as_str().unwrap_or("Unknown")),
                "blue",
            ))
        }
        if matches!(d.kind, Kind::Local | Kind::Host) {
            let cards = panel(true, 10);
            for (key, name) in [
                ("cpu_percent", "CPU"),
                ("memory_percent", "Memory"),
                ("disk_percent", "Disk"),
                ("temperature_c", "Temperature"),
                ("uptime_seconds", "Uptime"),
            ] {
                let card = panel(false, 6);
                card.add_css_class("card");
                card.set_hexpand(true);
                card.append(&label(name, "muted"));
                card.append(&label(&draw::metric(r, key), "number"));
                cards.append(&card)
            }
            col.append(&cards);
            if r.is_object() {
                col.append(&label(
                    &format!(
                        "{}    ↓ {}    ↑ {}",
                        r["interface"].as_str().unwrap_or(""),
                        draw::metric(r, "rx_bytes_per_sec"),
                        draw::metric(r, "tx_bytes_per_sec")
                    ),
                    "blue",
                ));
            }
        }
        let columns = panel(true, 20);
        for (heading, keys) in [
            (
                "System",
                &[
                    ("os", "OS"),
                    ("kernel", "Kernel"),
                    ("arch", "Architecture"),
                    ("chip", "CPU"),
                    ("cores", "Threads"),
                    ("load", "Load"),
                    ("tasks", "Tasks"),
                ][..],
            ),
            (
                "Memory",
                &[
                    ("MemTotal", "Total"),
                    ("MemAvailable", "Available"),
                    ("Cached", "Cached"),
                    ("SwapTotal", "Swap"),
                    ("SwapFree", "Swap free"),
                ][..],
            ),
            (
                "Network",
                &[
                    ("address", "MAC"),
                    ("operstate", "Link"),
                    ("mtu", "MTU"),
                    ("speed", "Mbit/s"),
                    ("rxsum", "Received"),
                    ("txsum", "Sent"),
                    ("errors", "Errors"),
                ][..],
            ),
        ] {
            let card = panel(false, 8);
            card.set_hexpand(true);
            card.add_css_class("card");
            let mut rows = vec![];
            for (key, name) in keys {
                if let Some(value) = self.details[*key].as_str() {
                    rows.push(format!("{name}  {value}"))
                }
            }
            if !rows.is_empty() {
                card.append(&label(heading, "blue"));
                for row in rows {
                    card.append(&label(&row, "body"))
                }
                columns.append(&card)
            }
        }
        col.append(&columns);
        if let Some(disks) = self.details["disk"].as_array() {
            col.append(&label("Filesystems", "blue"));
            for disk in disks.iter().filter_map(Value::as_str) {
                col.append(&label(disk, "body"))
            }
        }
        col
    }

    fn show(&self) {
        for t in self.sessions.values() {
            if let Some(parent) = t.parent().and_then(|p| p.downcast::<Panel>().ok()) {
                parent.remove(t)
            }
        }
        let root = panel(false, 14);
        root.add_css_class("root");
        let bar = panel(true, 12);
        let tx = &self.tx;
        if self.quitting {
            bar.append(&label("Quit and disconnect active sessions?", "warning"));
            bar.append(&button("Disconnect and quit", tx, || Event::Exit));
            bar.append(&button("Cancel", tx, || Event::Cancel));
        } else {
            if self.terminal {
                bar.append(&button("Machine details", tx, || Event::Back))
            }
            if self.device().is_some() {
                bar.append(&button("Lab map", tx, || Event::Map))
            }
            let title = label(
                if self.stale {
                    "STALE  /  check wallpaper service"
                } else if self.data.online {
                    "LABENCIO  /  LAN"
                } else {
                    "LABENCIO  /  away from LAN"
                },
                "accent",
            );
            title.set_hexpand(true);
            bar.append(&title);
            bar.append(&button("Refresh", tx, || Event::Refresh));
            let quit = button("Quit app", tx, || Event::Quit);
            if !self.busy.is_empty() {
                quit.set_sensitive(false);
                bar.append(&label(
                    &format!(
                        "Working on {}",
                        self.busy.iter().cloned().collect::<Vec<_>>().join(", ")
                    ),
                    "warning",
                ));
            }
            bar.append(&quit);
        }
        root.append(&bar);
        if let Some(d) = self.device() {
            let body = panel(true, 24);
            let side = panel(false, 6);
            side.set_size_request(200, -1);
            for device in &self.data.devices {
                let name = device.name.clone();
                let caption = format!(
                    "{}  {}",
                    if self.sessions.contains_key(&name) {
                        "›"
                    } else if device.ssh || device.kind == Kind::Local {
                        "●"
                    } else if device.ping == Some(true) || device.amt {
                        "◐"
                    } else {
                        "○"
                    },
                    name
                );
                let b = button(&caption, tx, move || Event::Select(name.clone()));
                if d.name == device.name {
                    b.add_css_class("active")
                }
                side.append(&b);
            }
            body.append(&scroll(&side));
            if let Some(t) = self.sessions.get(&d.name).filter(|_| self.terminal) {
                body.append(t)
            } else {
                let pane = scroll(&self.detail(d));
                pane.set_hexpand(true);
                body.append(&pane)
            }
            root.append(&body);
        } else {
            root.append(&self.map())
        }
        self.window.set_child(Some(&root));
        if let Some(t) = self.sessions.get(&self.selected).filter(|_| self.terminal) {
            t.grab_focus();
        }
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
        self.selected = name;
        self.pending = None;
        self.terminal = false;
        self.details = Value::Null;
        self.sample();
    }
    fn handle(&mut self, event: Event) -> bool {
        use Event::*;
        match event {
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
                if !self.busy.is_empty() {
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
        let mut changed = false;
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
        stale,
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
