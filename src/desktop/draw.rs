use super::*;
use ab_glyph::{point, Font, FontArc};

const W: usize = 3072;
const H: usize = 1920;
const TEXT: u32 = 0xeaf2f4;
const GREY: u32 = 0xaabec8;
const MUTED: u32 = 0x859da8;
const BLUE: u32 = 0x73cafa;
const AMBER: u32 = 0xffc473;
struct Canvas {
    pixels: Vec<u8>,
    fonts: [FontArc; 2],
    accent: u32,
    dots: Vec<(i32, i32, Option<bool>)>,
}
impl Canvas {
    fn new(settings: &Settings) -> Result<Self> {
        let load = |style: &str| -> Result<FontArc> {
            let path = format!("/usr/share/fonts/truetype/dejavu/DejaVuSansMono{style}.ttf");
            Ok(FontArc::try_from_vec(
                fs::read(&path).with_context(|| path)?,
            )?)
        };
        let code = settings.accent.trim_start_matches('#');
        ensure!(code.len() == 6, "Use #RRGGBB for accent");
        Ok(Self {
            pixels: [3, 6, 8].repeat(W * H),
            fonts: [load("")?, load("-Bold")?],
            accent: u32::from_str_radix(code, 16)?,
            dots: Vec::new(),
        })
    }
    fn pixel(&mut self, x: i32, y: i32, rgb: u32, alpha: f32) {
        if x < 0 || y < 0 || x >= W as i32 || y >= H as i32 {
            return;
        }
        let pos = 3 * (y as usize * W + x as usize);
        for (p, c) in self.pixels[pos..pos + 3]
            .iter_mut()
            .zip(&rgb.to_be_bytes()[1..])
        {
            *p = (*p as f32 * (1. - alpha) + *c as f32 * alpha) as u8;
        }
    }
    fn text(&mut self, x: i32, y: i32, s: &str, size: i32, color: u32, end: i32) {
        let f = self.fonts[usize::from(color != GREY)].clone();
        let px = size as f32 / f.units_per_em().unwrap() * f.height_unscaled();
        let step = size as f32 * 0.602;
        let limit = ((end - x) as f32 / step) as usize;
        let long = s.chars().count() > limit;
        for (i, c) in s.chars().take(limit).enumerate() {
            let c = if long && i + 1 == limit { '…' } else { c };
            let g = f.glyph_id(c).with_scale_and_position(
                px,
                point(x as f32 + i as f32 * step, y as f32 + size as f32 * 0.35),
            );
            if let Some(outline) = f.outline_glyph(g) {
                let p = outline.px_bounds().min;
                outline.draw(|a, b, v| {
                    self.pixel(p.x as i32 + a as i32, p.y as i32 + b as i32, color, v)
                });
            }
        }
    }
    fn rule(&mut self, y: i32) {
        for x in 176..2896 {
            for j in 0..2 {
                self.pixel(x, y + j, 0x2b424c, 1.)
            }
        }
    }
    fn title(&mut self) {
        let glyphs = [
            [16, 16, 16, 16, 16, 16, 31],
            [14, 17, 17, 31, 17, 17, 17],
            [30, 17, 17, 30, 17, 17, 30],
            [31, 16, 16, 30, 16, 16, 31],
            [17, 25, 25, 21, 19, 19, 17],
            [15, 16, 16, 16, 16, 16, 15],
            [31, 4, 4, 4, 4, 4, 31],
            [14, 17, 17, 17, 17, 17, 14],
        ];
        for (n, g) in glyphs.iter().enumerate() {
            for (j, row) in g.iter().enumerate() {
                for i in 0..5 {
                    if row & (16 >> i) != 0 {
                        for x in 0..15 {
                            for y in 0..15 {
                                self.pixel(
                                    176 + (n as i32 * 6 + i) * 16 + x,
                                    134 + j as i32 * 16 + y,
                                    self.accent,
                                    1.,
                                );
                            }
                        }
                    }
                }
            }
        }
        for (x, label, status) in [
            (190, "REPLY", Some(true)),
            (390, "NO REPLY", Some(false)),
            (650, "UNKNOWN", None),
        ] {
            self.dots.push((x, 295, status));
            self.text(x + 26, 295, label, 28, GREY, 1080);
        }
    }
    fn save(&mut self, dir: &Path, bright: bool) -> Result<()> {
        for x in 955..1017 {
            for y in 232..245 {
                self.pixel(x, y, if bright { self.accent } else { 0x20483e }, 1.)
            }
        }
        for (x, y, state) in self.dots.clone() {
            let color = match state {
                Some(true) => self.accent,
                Some(false) => AMBER,
                None => MUTED,
            };
            for i in -19..=19 {
                for j in -19..=19 {
                    let r = ((i * i + j * j) as f32).sqrt();
                    let lit = bright && state == Some(true);
                    let alpha = if lit && r < 19. {
                        if r < 11. {
                            1.
                        } else if r < 15. {
                            0.32
                        } else {
                            0.12
                        }
                    } else {
                        (10. - r).clamp(0., 1.)
                    };
                    if alpha > 0. {
                        self.pixel(x + i, y + j, color, alpha)
                    }
                }
            }
        }
        let mut png = Vec::new();
        let mut enc = png::Encoder::new(&mut png, W as u32, H as u32);
        enc.set_color(png::ColorType::Rgb);
        enc.set_compression(png::Compression::Fast);
        enc.write_header()?.write_image_data(&self.pixels)?;
        atomic(&dir.join(if bright { "high.png" } else { "low.png" }), &png)
    }
    fn host(&mut self, d: &mut Device, y: i32, port: &str, accent: u32) {
        d.rect = Some([165, y - 26, 2900, y + 65]);
        let local = d.kind == Kind::Local;
        if !local {
            self.dots.push((390, y, d.ping));
        }
        self.text(180, y, port, 33, accent, 365);
        self.text(427, y, &d.name, 36, TEXT, 785);
        self.text(
            795,
            y,
            &d.model,
            if d.model.len() > 32 { 31 } else { 33 },
            GREY,
            1470,
        );
        self.text(1480, y, &ip(d), 34, accent, 1910);
        self.text(1935, y, &d.ram, 32, TEXT, 2150);
        self.text(2160, y, &d.drives, 32, GREY, 2550);
        self.text(
            2570,
            y,
            &d.role,
            if d.role.len() > 18 { 28 } else { 30 },
            accent,
            2900,
        );
        self.text(
            427,
            y + 40,
            if local {
                "LOCAL"
            } else if d.ssh {
                "SSH"
            } else if d.amt {
                "AMT"
            } else {
                "—"
            },
            27,
            if d.amt { AMBER } else { BLUE },
            785,
        );
        if d.runner {
            self.text(
                540,
                y + 40,
                d.reading["runner"].as_str().unwrap_or("UNKNOWN"),
                27,
                AMBER,
                785,
            );
        }
        if d.reading.is_null() {
            return;
        }
        for (x, label, key, end) in [
            (795, "CPU", "cpu_percent", 1035),
            (
                1040,
                if d.reading["temperature_source"] == "ACPI" {
                    "ACPI"
                } else {
                    "TEMP"
                },
                "temperature_c",
                1275,
            ),
            (1280, "MEM", "memory_percent", 1475),
            (1480, "DISK", "disk_percent", 1725),
            (1730, "UP", "uptime_seconds", 2150),
            (2160, "↓ RX", "rx_bytes_per_sec", 2550),
            (2570, "↑ TX", "tx_bytes_per_sec", 2900),
        ] {
            self.text(x, y + 40, label, 26, MUTED, end);
            self.text(
                x + label.chars().count() as i32 * 17 + 12,
                y + 40,
                &metric(&d.reading, key),
                27,
                if x >= 2160 { BLUE } else { self.accent },
                end,
            );
        }
    }
}
pub(super) fn metric(row: &Value, key: &str) -> String {
    let Some(n) = row[key].as_f64() else {
        return "—".into();
    };
    match key {
        "temperature_c" => format!("{n:.0}°C"),
        "cpu_percent" => format!("{n:.1}%"),
        "uptime_seconds" => {
            let t = n as u64;
            format!("{}d {:02}h {:02}m", t / 86400, t / 3600 % 24, t / 60 % 60)
        }
        "rx_bytes_per_sec" | "tx_bytes_per_sec" => {
            let mut rate = n;
            for unit in ["B/s", "kB/s", "MB/s", "GB/s"] {
                if rate < 1000. {
                    return if rate < 10. && unit != "B/s" {
                        format!("{rate:.1} {unit}")
                    } else {
                        format!("{rate:.0} {unit}")
                    };
                }
                rate /= 1000.;
            }
            "—".into()
        }
        _ => format!("{n:.0}%"),
    }
}
pub(super) fn ip(d: &Device) -> String {
    d.ip.map(|v| v.to_string()).unwrap_or_default()
}
enum Line {
    Group(String),
    Free(String),
    Machine(usize),
}
pub(super) fn render(
    dir: &Path,
    s: &Settings,
    net: &network::Network,
    snap: &mut Snapshot,
    page: usize,
) -> Result<()> {
    let mut c = Canvas::new(s)?;
    c.title();
    let ds = &mut snap.devices;
    let accent = c.accent;
    let mut lines = Vec::new();
    for (name, sw) in &net.topology.switches {
        let free = (1..=sw.ports)
            .filter(|p| {
                Some(*p) != sw.uplink
                    && !ds
                        .iter()
                        .any(|d| d.kind == Kind::Host && d.switch == *name && d.port == Some(*p))
            })
            .collect::<Vec<_>>();
        lines.push(Line::Group(name.clone()));
        let mut last = 0;
        for p in 1..=sw.ports {
            if let Some(i) = ds
                .iter()
                .position(|d| d.kind == Kind::Host && d.switch == *name && d.port == Some(p))
            {
                lines.push(Line::Machine(i));
            } else if s.show_free_ports && free.contains(&p) && p > last {
                last = p;
                while free.contains(&(last + 1)) {
                    last += 1;
                }
                lines.push(Line::Free(if last == p {
                    format!("{p:02}")
                } else {
                    format!("{p:02}–{last:02}")
                }));
            }
        }
    }
    for (i, d) in ds
        .iter()
        .enumerate()
        .filter(|(_, d)| d.kind == Kind::Host && d.switch.is_empty())
    {
        if !lines
            .iter()
            .any(|l| matches!(l,Line::Group(g) if g.is_empty()))
        {
            lines.push(Line::Group(String::new()));
        }
        let _ = d;
        lines.push(Line::Machine(i));
    }
    let mut pages = vec![Vec::new()];
    let mut height = 0;
    let mut group = String::new();
    for l in lines {
        let step = match &l {
            Line::Group(_) => 76,
            Line::Free(_) => 44,
            Line::Machine(_) => 96,
        };
        if height + step + if matches!(l, Line::Group(_)) { 96 } else { 0 } > 1260 {
            pages.push(vec![]);
            height = 0;
            if !matches!(l, Line::Group(_)) {
                pages.last_mut().unwrap().push(Line::Group(group.clone()));
                height = 76;
            }
        }
        if let Line::Group(n) = &l {
            group = n.clone();
        }
        pages.last_mut().unwrap().push(l);
        height += step;
    }
    let top = ds
        .iter()
        .enumerate()
        .filter_map(|(i, d)| matches!(d.kind, Kind::Router | Kind::Mesh).then_some(i))
        .collect::<Vec<_>>();
    let count = pages.len().max(top.len().div_ceil(6));
    if count > 1 {
        c.text(
            893,
            295,
            &format!("{}/{}", page % count + 1, count),
            27,
            MUTED,
            1110,
        );
    }
    for (j, &i) in top
        .chunks(6)
        .nth(page % top.len().div_ceil(6))
        .unwrap()
        .iter()
        .enumerate()
    {
        let d = &mut ds[i];
        let x = 1160 + (j % 3) as i32 * 590;
        let y = 148 + (j / 3) as i32 * 106;
        d.rect = Some([x - 25, y - 28, x + 530, y + 70]);
        c.dots.push((x, y, d.ping));
        c.text(x + 32, y, &d.name, 34, TEXT, x + 390);
        c.text(x + 32, y + 44, &ip(d), 29, BLUE, x + 345);
        c.text(
            x + 350,
            y + 44,
            if d.kind == Kind::Mesh {
                "Mesh"
            } else if d.ssh {
                "SSH"
            } else {
                "Router"
            },
            25,
            GREY,
            x + 545,
        );
    }
    c.rule(344);
    for (x, title) in [
        (180, "PORT"),
        (427, "HOST"),
        (795, "HARDWARE"),
        (1480, "IPv4"),
        (1935, "RAM"),
        (2160, "DRIVES"),
        (2570, "NETWORK"),
    ] {
        c.text(x, 397, title, 30, MUTED, 2900);
    }
    let mut y = 449;
    let mut color = BLUE;
    for line in &pages[page % pages.len()] {
        match line {
            Line::Group(name) => {
                color = if color == BLUE { accent } else { BLUE };
                c.text(
                    180,
                    y + 20,
                    if name.is_empty() { "Unassigned" } else { name },
                    37,
                    color,
                    1030,
                );
                if let Some(d) = ds
                    .iter_mut()
                    .find(|d| d.kind == Kind::Switch && d.name == *name)
                {
                    d.rect = Some([160, y - 10, 2900, y + 47]);
                    c.dots.push((1070, y + 20, d.ping));
                    c.text(1110, y + 20, &d.model, 30, GREY, 1470);
                    c.text(1480, y + 20, &ip(d), 34, color, 1900);
                    if let Some(p) = d.port {
                        c.text(
                            1935,
                            y + 20,
                            &format!("P{p} uplink  {}", d.switch),
                            29,
                            GREY,
                            2900,
                        );
                    }
                }
                y += 76;
            }
            Line::Free(port) => {
                c.text(180, y + 20, port, 31, color, 400);
                c.text(427, y + 20, "free", 32, MUTED, 780);
                y += 44;
            }
            Line::Machine(i) => {
                let d = &mut ds[*i];
                let port = d
                    .port
                    .map(|p| format!("├─ {p:02}"))
                    .unwrap_or_else(|| "—".into());
                c.host(d, y + 20, &port, color);
                y += 96;
            }
        }
    }
    c.rule(1715);
    let local = ds.last_mut().unwrap();
    let port = local.switch.clone();
    c.host(local, 1770, &port, GREY);
    c.save(dir, false)?;
    c.save(dir, true)
}
