//! The on-screen keyboard, for a controller, fingers or a mouse. Every screen that takes text uses this one: it holds a
//! `Board` in its view, and `App` below says what its text is and what follows once it's done.
use super::*;

/// What a key does.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Tap {
    Char(char),
    Text(&'static str),
    Delete,
    /// Shows the next set of letters.
    Layer,
    Done,
}

/// A key on the bottom row: how many letters wide it is, its name, what it does and the button that does the same.
type Wide = (usize, &'static str, Tap, &'static str);

pub struct Layout {
    /// Each set of letters and its name, ten to a row.
    layers: &'static [(&'static str, [&'static str; 4])],
    last: &'static [Wide],
    /// What the keys of a real keyboard do.
    desk: [[&'static str; 3]; 2],
}

pub static SEARCH: Layout = Layout {
    layers: &[("abc", ["1234567890", "qwertyuiop", "asdfghjkl'", "zxcvbnm-.&"])],
    last: &[(4, "Space", Tap::Text(" "), "Y"), (3, "Delete", Tap::Delete, "X"), (3, "Done", Tap::Done, "Menu")],
    desk: [["", "Enter", "Results"], ["", "Esc", "Close"]],
};
pub static ADDRESS: Layout = Layout {
    layers: &[("abc", ["1234567890", "qwertyuiop", "asdfghjkl/", "zxcvbnm-.:"])],
    last: &[(4, ".com", Tap::Text(".com"), "Y"), (3, "Delete", Tap::Delete, "X"), (3, "Connect", Tap::Done, "Menu")],
    desk: [["", "Enter", "Connect"], ["", "Esc", "Close"]],
};
pub static FOLDER: Layout = Layout {
    layers: &[
        ("abc", ["1234567890", "qwertyuiop", "asdfghjkl\\", "zxcvbnm-./"]),
        ("ABC", ["1234567890", "QWERTYUIOP", "ASDFGHJKL\\", "ZXCVBNM-./"]),
        ("#+=", ["1234567890", "!@#$%^&*()", "_-+=[]{}:\\", "~`';,|<>./"]),
    ],
    last: &[
        (2, "", Tap::Layer, "LT"),
        (3, "Space", Tap::Text(" "), "Y"),
        (2, "Delete", Tap::Delete, "X"),
        (3, "Done", Tap::Done, "Menu"),
    ],
    desk: [["", "Enter", "Use this folder"], ["", "Esc", "Back"]],
};
const PAD: [[&str; 3]; 2] = [["A", "", "Type"], ["B", "", "Close"]];

const COLS: usize = 10;
const ROWS: usize = 5;
/// As many keys as any layout has.
const KEYS: usize = 44;
const KEY: f32 = 44.0;
const SPACE: f32 = 6.0;
const EDGE: f32 = 16.0;
/// How far a key stands out, and so how far it can be pushed in.
const LIP: f32 = 3.0;
/// How long Delete is held before it repeats, and how fast it does.
const HOLD: Duration = Duration::from_millis(340);
const AGAIN: Duration = Duration::from_millis(70);

/// Where the keyboard goes: in the middle, along the bottom.
pub fn area(full: Rect) -> Rect {
    let size = vec2((full.width() - GUTTER * 2.0).min(780.0), ROWS as f32 * (KEY + SPACE) + EDGE * 2.0 - SPACE);
    Rect::from_min_size(pos2(full.center().x - size.x / 2.0, full.bottom() - FOOT - 10.0 - size.y), size)
}

/// A key's row, its first column and how many it spans.
type Spot = (usize, usize, usize);

/// What a finger or button did to the keys, in order.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Felt {
    /// A key went down. It's heard now, though most type once they're let go.
    Down(Tap),
    /// A finger slid onto another key.
    Over,
    Type(Tap),
}

/// What a press did.
enum Did {
    Nothing,
    Moved,
    Typed(Tap),
    Close,
    /// Went up or down past the keys.
    Past,
}

struct Finger {
    /// None is the mouse.
    id: Option<(TouchDeviceId, TouchId)>,
    key: Option<usize>,
    /// It has typed, so letting go does nothing more.
    spent: bool,
    /// When Delete, held down, next repeats.
    again: Instant,
}

pub struct Board {
    layout: &'static Layout,
    layer: usize,
    row: usize,
    col: usize,
    fingers: Vec<Finger>,
    /// Touched or clicked last, so no key is singled out.
    direct: bool,
    /// Fingers hide the keys they're on, so those show above them.
    thumbs: bool,
    /// How far each key is pushed in and lit, and how far the keyboard has slid up; all from 0 to 1.
    down: [f32; KEYS],
    up: f32,
    /// The selection on its way between keys, from the keyboard's corner.
    at: Option<Rect>,
}

impl Board {
    pub fn new(layout: &'static Layout) -> Self {
        Board {
            layout,
            layer: 0,
            row: 1,
            col: 0,
            fingers: vec![],
            direct: false,
            thumbs: false,
            down: [0.0; KEYS],
            up: 0.0,
            at: None,
        }
    }

    pub fn hints(&self, pad: bool) -> &'static [[&'static str; 3]] {
        if pad { &PAD } else { &self.layout.desk }
    }

    fn len(&self) -> usize {
        (ROWS - 1) * COLS + self.layout.last.len()
    }

    fn spot(&self, i: usize) -> Spot {
        let wide = (ROWS - 1) * COLS;
        if i < wide {
            return (i / COLS, i % COLS, 1);
        }
        let before = self.layout.last[..i - wide].iter().map(|k| k.0).sum();
        (ROWS - 1, before, self.layout.last[i - wide].0)
    }

    /// The key at a row and column.
    fn key(&self, row: usize, col: usize) -> usize {
        (0..self.len()).find(|i| { let (r, c, n) = self.spot(*i); r == row && (c..c + n).contains(&col) }).unwrap_or(0)
    }

    fn tap(&self, i: usize) -> Tap {
        let (r, c, _) = self.spot(i);
        match self.layout.layers[self.layer].1.get(r) {
            Some(row) => Tap::Char(row.chars().nth(c).unwrap_or(' ')),
            None => self.layout.last[i - (ROWS - 1) * COLS].2,
        }
    }

    fn name(&self, i: usize) -> String {
        match self.tap(i) {
            Tap::Char(c) => c.into(),
            Tap::Layer => self.layout.layers[(self.layer + 1) % self.layout.layers.len()].0.into(),
            _ => self.layout.last[i - (ROWS - 1) * COLS].1.into(),
        }
    }

    /// A key's place from the keyboard's corner.
    fn rect(&self, i: usize, width: f32) -> Rect {
        let (r, c, n) = self.spot(i);
        let w = (width - EDGE * 2.0 + SPACE) / COLS as f32;
        let min = pos2(EDGE + c as f32 * w, EDGE + r as f32 * (KEY + SPACE));
        Rect::from_min_size(min, vec2(n as f32 * w - SPACE, KEY))
    }

    /// The key a finger is on. The gaps belong to the nearest key, so none is ever missed.
    fn under(&self, panel: Rect, at: Pos2) -> Option<usize> {
        let at = at - panel.min.to_vec2();
        (0..self.len()).find(|i| {
            let r = self.rect(*i, panel.width()).expand(SPACE / 2.0);
            // Shared edges belong to one of the two.
            (r.left()..r.right()).contains(&at.x) && (r.top()..r.bottom()).contains(&at.y)
        })
    }

    fn push(&mut self, i: usize) {
        self.down[i] = 1.0;
    }

    /// Does what the board does by itself when a key is used.
    fn used(&mut self, t: Tap) {
        if t == Tap::Layer {
            self.layer = (self.layer + 1) % self.layout.layers.len();
        }
    }

    /// A press on a controller or an arrow key. `hands` is whether OK types the selected key: with a real keyboard, it's
    /// Enter instead.
    fn act(&mut self, a: Act, hands: bool, held: bool) -> Did {
        let direct = std::mem::take(&mut self.direct);
        let button = |name| self.layout.last.iter().position(|k| hands && k.3 == name).map(|i| i + (ROWS - 1) * COLS);
        let i = match a {
            Act::Up if self.row == 0 => return Did::Past,
            Act::Up => {
                self.row -= 1;
                return Did::Moved;
            }
            Act::Down if self.row + 1 == ROWS => return Did::Past,
            Act::Down => {
                self.row += 1;
                return Did::Moved;
            }
            Act::Left | Act::Right => {
                let (_, c, n) = self.spot(self.key(self.row, self.col));
                self.col = if a == Act::Left { c + COLS - 1 } else { c + n } % COLS;
                return Did::Moved;
            }
            Act::Back => return Did::Close,
            Act::Ok if hands => Some(self.key(self.row, self.col)),
            Act::Ok => return Did::Typed(Tap::Done),
            Act::Filter if !hands => return Did::Past,
            Act::Filter => button("Y"),
            Act::Search => button("X"),
            Act::Favorite => button("Menu"),
            Act::PrevLetter if !held => button("LT"),
            _ => None,
        };
        let Some(i) = i else {
            self.direct = direct;
            return Did::Nothing;
        };
        self.push(i);
        let t = self.tap(i);
        self.used(t);
        Did::Typed(t)
    }

    /// Follows every finger, not only the first, so two thumbs can type at full speed.
    fn feel(&mut self, i: &InputState, panel: Rect, now: Instant) -> Vec<Felt> {
        let mut out = vec![];
        // The first finger is also reported as a mouse.
        let touch = i.any_touches() || i.events.iter().any(|e| matches!(e, Event::Touch { .. }));
        for e in &i.events {
            match *e {
                Event::Touch { device_id, id, phase, pos, .. } => {
                    let id = Some((device_id, id));
                    match phase {
                        TouchPhase::Start => self.land(id, self.under(panel, pos), now, &mut out),
                        TouchPhase::Move => self.slide(id, self.under(panel, pos), &mut out),
                        TouchPhase::End => self.lift(id, &mut out),
                        TouchPhase::Cancel => self.fingers.retain(|f| f.id != id),
                    }
                }
                Event::PointerButton { pos, button: PointerButton::Primary, pressed, .. } if !touch => match pressed {
                    true => self.land(None, self.under(panel, pos), now, &mut out),
                    false => self.lift(None, &mut out),
                },
                Event::PointerMoved(pos) if !touch => self.slide(None, self.under(panel, pos), &mut out),
                _ => {}
            }
        }
        if !i.any_touches() && !i.pointer.primary_down() {
            self.fingers.clear();
        }
        for n in 0..self.fingers.len() {
            if self.fingers[n].key.is_some_and(|k| self.tap(k) == Tap::Delete) && now >= self.fingers[n].again {
                self.fingers[n].again = now + AGAIN;
                out.extend([Felt::Down(Tap::Delete), Felt::Type(Tap::Delete)]);
            }
        }
        out
    }

    fn land(&mut self, id: Option<(TouchDeviceId, TouchId)>, key: Option<usize>, now: Instant, out: &mut Vec<Felt>) {
        let Some(k) = key else { return };
        // The next key going down finishes the one before it, so letters keep the order they were pressed in.
        for n in 0..self.fingers.len() {
            self.finish(n, out);
        }
        (self.row, self.col, _) = self.spot(k);
        (self.direct, self.thumbs) = (true, id.is_some());
        self.push(k);
        let t = self.tap(k);
        out.push(Felt::Down(t));
        let spent = t == Tap::Delete;
        if spent {
            out.push(Felt::Type(t));
        }
        self.fingers.push(Finger { id, key, spent, again: now + HOLD });
    }

    fn slide(&mut self, id: Option<(TouchDeviceId, TouchId)>, to: Option<usize>, out: &mut Vec<Felt>) {
        let moved = |f: &Finger| f.id == id && f.key != to && (f.key.is_some() || !f.spent);
        let Some(n) = self.fingers.iter().position(moved) else { return };
        if self.fingers[n].spent {
            // Off Delete, it stops.
            self.fingers[n].key = None;
            return;
        }
        // Delete works as it's pressed, so it can't be slid onto.
        let to = to.filter(|k| self.tap(*k) != Tap::Delete);
        self.fingers[n].key = to;
        if let Some(k) = to {
            (self.row, self.col, _) = self.spot(k);
            self.push(k);
            out.push(Felt::Over);
        }
    }

    fn lift(&mut self, id: Option<(TouchDeviceId, TouchId)>, out: &mut Vec<Felt>) {
        if let Some(n) = self.fingers.iter().position(|f| f.id == id) {
            self.finish(n, out);
            self.fingers.remove(n);
        }
    }

    /// Types the key a finger is on, once.
    fn finish(&mut self, n: usize, out: &mut Vec<Felt>) {
        let f = &mut self.fingers[n];
        if std::mem::replace(&mut f.spent, true) {
            return;
        }
        if let Some(k) = f.key.take() {
            let t = self.tap(k);
            self.used(t);
            out.push(Felt::Type(t));
        }
    }

    /// Lights the keys of what was typed on a real keyboard.
    fn echo(&mut self, text: &str) {
        for c in text.chars() {
            let same = |t| matches!(t, Tap::Char(k) if k.eq_ignore_ascii_case(&c)) || c == ' ' && t == Tap::Text(" ");
            if let Some(i) = (0..self.len()).find(|i| same(self.tap(*i))) {
                self.push(i);
            }
        }
    }

    /// Moves everything on by a frame, and asks for another while anything still moves.
    fn ease(&mut self, ui: &Ui, width: f32) {
        let dt = ui.input(|i| i.stable_dt).min(0.05);
        let near = |rate: f32| (-dt * rate).exp();
        let mut moving = false;
        for i in 0..self.len() {
            let held = self.fingers.iter().any(|f| f.key == Some(i));
            let v = &mut self.down[i];
            *v = if held { 1.0 } else { *v * near(28.0) };
            if *v < 0.03 {
                *v = 0.0;
            }
            moving |= *v > 0.0 && !held;
        }
        self.up = if self.up > 0.995 { 1.0 } else { 1.0 - (1.0 - self.up) * near(40.0) };
        moving |= self.up < 1.0;
        let to = self.rect(self.key(self.row, self.col), width);
        let at = self.at.unwrap_or(to);
        let left = (at.min - to.min).length() + (at.max - to.max).length();
        // Under a finger it's hidden, and it starts from there next time.
        let part = near(65.0);
        self.at = Some(match self.direct || left < 0.5 {
            true => to,
            false => Rect::from_min_max(to.min + (at.min - to.min) * part, to.max + (at.max - to.max) * part),
        });
        moving |= !self.direct && left >= 0.5;
        if moving {
            ui.ctx().request_repaint();
        }
        let now = Instant::now();
        for f in self.fingers.iter().filter(|f| f.key.is_some_and(|k| self.tap(k) == Tap::Delete)) {
            ui.ctx().request_repaint_after(f.again.saturating_duration_since(now));
        }
    }

    fn show(&mut self, ui: &mut Ui, full: Rect, pad: bool) -> Vec<Felt> {
        let panel = area(full);
        // Touches between the keys stop here instead of reaching a game behind them.
        ui.interact(panel, Id::new("keyboard"), Sense::click_and_drag());
        let felt = ui.input(|i| self.feel(i, panel, Instant::now()));
        self.ease(ui, panel.width());
        let mut p = ui.painter().clone();
        p.set_opacity(self.up);
        let panel = panel.translate(vec2(0.0, (1.0 - self.up) * 20.0));
        let p = &p;
        frost::frost(p, panel, 14.0, self.up);
        self.draw(p, panel, pad);
        felt
    }

    /// Darkens what's behind it, more towards the bottom.
    fn fade(&self, ui: &Ui, full: Rect) {
        let top = area(full).top();
        let mut fade = Mesh::default();
        for (y, dark) in [(top - 90.0, 0.0), (top + 60.0, 130.0), (full.bottom() - FOOT, 190.0)] {
            for x in [full.left(), full.right()] {
                fade.colored_vertex(pos2(x, y), Color32::from_black_alpha((dark * self.up) as u8));
            }
        }
        for i in 0..4 {
            fade.add_triangle(i, i + 1, i + 2);
        }
        ui.painter().add(fade);
    }

    fn draw(&self, p: &Painter, panel: Rect, pad: bool) {
        p.rect(panel, 14.0, SURFACE.gamma_multiply(0.6), Stroke::new(1.0, Color32::from_white_alpha(28)), StrokeKind::Inside);
        let place = |r: Rect| r.translate(panel.min.to_vec2());
        // The top of a key, over the edge it's pushed down to.
        let face = |r: Rect, down: f32| {
            let top = Rect::from_min_size(r.min, r.size() - vec2(0.0, LIP));
            top.translate(vec2(0.0, LIP * down)).shrink(1.5 * down)
        };
        let on = self.at.filter(|_| !self.direct);
        for i in 0..self.len() {
            let (r, down) = (place(self.rect(i, panel.width())), self.down[i]);
            p.rect_filled(r, 8.0, BG.gamma_multiply(0.6));
            p.rect_filled(face(r, down), 8.0, SURFACE_3.gamma_multiply(0.75).lerp_to_gamma(ACCENT, down));
        }
        if let Some(r) = on {
            let i = self.key(self.row, self.col);
            p.rect_filled(face(place(r), self.down[i]), 8.0, ACCENT.lerp_to_gamma(Color32::WHITE, self.down[i] * 0.4));
        }
        for i in 0..self.len() {
            let r = self.rect(i, panel.width());
            // Letters turn dark as the selection passes under them.
            let part = on.map(|o| o.intersect(r)).filter(|o| o.is_positive()).map_or(0.0, |o| o.area() / r.area());
            let under = part.max(self.down[i]);
            let b = face(place(r), self.down[i]);
            centered(p, b, &self.name(i), bold(16.0), TEXT.lerp_to_gamma(BG, under));
            if let (true, Some(wide)) = (pad && !self.direct, i.checked_sub((ROWS - 1) * COLS)) {
                button(p, b.left() + 10.0, b.center().y, self.layout.last[wide].3, true);
            }
        }
        for i in (0..(ROWS - 1) * COLS).filter(|i| self.thumbs && self.direct && self.down[*i] > 0.0) {
            let r = place(self.rect(i, panel.width()));
            let size = vec2(r.width().max(48.0) + 8.0, 60.0);
            let b = Rect::from_center_size(pos2(r.center().x, r.top() - 8.0 - size.y / 2.0), size);
            let mut p = p.clone();
            p.multiply_opacity(self.down[i]);
            p.rect(b, 12.0, SURFACE_3, Stroke::new(2.0, ACCENT), StrokeKind::Inside);
            centered(&p, b, &self.name(i), bold(28.0), TEXT);
        }
    }
}

/// A screen of its own to type on: what's written, and the keyboard.
pub struct Entry {
    pub text: String,
    pub board: Board,
}

impl Entry {
    pub fn new(layout: &'static Layout) -> Self {
        Entry { text: String::new(), board: Board::new(layout) }
    }
}

impl View {
    pub(super) fn board(&self) -> Option<&Board> {
        match self {
            View::Search(b) => Some(b),
            View::Server(server::Step::Type(e)) | View::Folders(folders::Place::Typed(e), _) => Some(&e.board),
            _ => None,
        }
    }

    fn board_mut(&mut self) -> Option<&mut Board> {
        match self {
            View::Search(b) => Some(b),
            View::Server(server::Step::Type(e)) | View::Folders(folders::Place::Typed(e), _) => Some(&mut e.board),
            _ => None,
        }
    }
}

/// What the keyboard writes to. A new screen that takes text is added to these and to `View::board`.
impl App {
    fn written(&self) -> &str {
        match &self.view {
            View::Server(server::Step::Type(e)) | View::Folders(folders::Place::Typed(e), _) => &e.text,
            _ => &self.query.text,
        }
    }

    fn rewrite(&mut self, text: String) {
        match &mut self.view {
            View::Server(server::Step::Type(e)) | View::Folders(folders::Place::Typed(e), _) => e.text = text,
            _ => self.show(Query { text, ..self.query.clone() }),
        }
    }

    fn entered(&mut self) {
        match self.view {
            View::Server(_) => self.server_entered(),
            View::Folders(..) => self.folder_entered(),
            _ => self.view = View::Grid,
        }
    }

    pub(super) fn put_away(&mut self) {
        match self.view {
            View::Folders(..) => self.seek(None),
            View::Server(_) => self.settings(0),
            _ => self.view = View::Grid,
        }
    }
}

impl App {
    pub(super) fn search(&mut self) {
        self.view = View::Search(Board::new(&SEARCH));
    }

    fn enter(&mut self, t: Tap) {
        if self.view.board().is_none() {
            return;
        }
        let mut text = self.written().to_string();
        match t {
            Tap::Char(c) => text.push(c),
            Tap::Text(s) => text.push_str(s),
            Tap::Delete if text.pop().is_none() => return,
            Tap::Delete => {}
            Tap::Layer => return,
            Tap::Done => return self.entered(),
        }
        self.rewrite(text);
    }

    fn click(&self, t: Tap) {
        match t {
            // Nothing's left to delete, and it's quiet.
            Tap::Delete if self.written().is_empty() => {}
            Tap::Delete => self.sounds.play(Sound::Erase),
            Tap::Done => self.sounds.play(Sound::Ok),
            _ => self.sounds.play(Sound::Key),
        }
    }

    /// Takes a press if the keyboard is up, and returns whether it was.
    pub(super) fn act_board(&mut self, a: Act) -> bool {
        let (hands, held) = (self.input.pad || cfg!(feature = "script"), self.input.run > 0);
        let Some(b) = self.view.board_mut() else { return false };
        match b.act(a, hands, held) {
            Did::Nothing => {}
            Did::Moved => self.sounds.play(if held { Sound::Glide } else { Sound::Move }),
            Did::Typed(t) => {
                self.click(t);
                self.enter(t);
            }
            Did::Close => {
                self.sounds.play(Sound::Back);
                self.put_away();
            }
            // The results are right above and below the keys.
            Did::Past if matches!(self.view, View::Search(_)) => {
                self.sounds.play(Sound::Move);
                self.view = View::Grid;
            }
            Did::Past => {}
        }
        true
    }

    /// Adds what was typed or pasted with a real keyboard.
    pub(super) fn typed(&mut self, ctx: &Context) {
        let Some(b) = self.view.board_mut() else { return };
        let mut taps: Vec<Result<String, ()>> = vec![];
        ctx.input(|i| {
            for e in &i.events {
                match e {
                    Event::Text(t) => {
                        b.echo(t);
                        taps.push(Ok(t.trim_matches(['\r', '\n']).into()));
                    }
                    Event::Paste(t) => taps.push(Ok(t.trim_matches(['\r', '\n']).into())),
                    Event::Key { key: Key::Backspace, pressed: true, .. } => taps.push(Err(())),
                    _ => {}
                }
            }
        });
        if taps.is_empty() {
            return;
        }
        let mut text = self.written().to_string();
        for t in taps {
            match t {
                Ok(t) => text.push_str(&t),
                Err(()) => drop(text.pop()),
            }
        }
        if text != self.written() {
            self.rewrite(text);
        }
    }

    pub(super) fn draw_board(&mut self, ui: &mut Ui, full: Rect) {
        let pad = self.input.pad;
        let search = matches!(self.view, View::Search(_));
        let Some(b) = self.view.board_mut() else { return };
        // Screens of their own to type on are dark already.
        if search {
            b.fade(ui, full);
        }
        for f in b.show(ui, full, pad) {
            match f {
                Felt::Down(t) => self.click(t),
                Felt::Over => self.sounds.play(Sound::Glide),
                Felt::Type(t) => self.enter(t),
            }
        }
    }

    /// Everything a screen of its own to type on shows: what it's for, what's written and the keyboard.
    pub(super) fn draw_entry(&mut self, ui: &mut Ui, full: Rect, title: &str, note: &str) {
        let p = ui.painter().clone();
        let shade = ui.interact(full, Id::new("shade"), Sense::click_and_drag());
        p.rect_filled(full, 0.0, Color32::from_black_alpha(220));
        let r = area(full);
        let field = Rect::from_min_size(r.min - vec2(0.0, 68.0), vec2(r.width(), 52.0));
        line(&p, field.min - vec2(0.0, 66.0), title, bold(20.0), TEXT, r.width());
        line(&p, field.min - vec2(0.0, 34.0), note, plain(14.0), TEXT_2, r.width());
        p.rect(field, 10.0, SURFACE, Stroke::new(1.0, ACCENT), StrokeKind::Inside);
        // Long text shows its end, where it's being typed.
        let text = p.layout_no_wrap(format!("{}|", self.written()), plain(17.0), TEXT);
        let inner = field.shrink2(vec2(16.0, 2.0));
        let x = inner.left().min(inner.right() - text.size().x);
        p.with_clip_rect(inner).galley(pos2(x, field.top() + 16.0), text, TEXT);
        if shade.clicked() && shade.interact_pointer_pos().is_some_and(|c| c.y < field.top() - 80.0) {
            return self.put_away();
        }
        self.draw_board(ui, full);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PANEL: Rect = Rect { min: Pos2::ZERO, max: Pos2::new(780.0, 276.0) };

    struct Desk(Context, Board, Instant);

    impl Desk {
        fn new() -> Self {
            Desk(Context::default(), Board::new(&SEARCH), Instant::now())
        }

        fn key(&self, t: Tap) -> Pos2 {
            let i = (0..self.1.len()).find(|i| self.1.tap(*i) == t).unwrap();
            self.1.rect(i, PANEL.width()).center()
        }

        /// A frame with these events in it, `ms` after the start; returns what it typed.
        fn frame(&mut self, ms: u64, events: Vec<Event>) -> Vec<Tap> {
            let (b, now, mut felt) = (&mut self.1, self.2 + Duration::from_millis(ms), vec![]);
            let _ = self.0.run(RawInput { events, ..Default::default() }, |c| felt = c.input(|i| b.feel(i, PANEL, now)));
            felt.into_iter().filter_map(|f| if let Felt::Type(t) = f { Some(t) } else { None }).collect()
        }

        /// As it really comes: the first finger is reported as a mouse too.
        fn touch(&mut self, ms: u64, finger: u64, phase: TouchPhase, pos: Pos2) -> Vec<Tap> {
            let mut all = vec![Event::Touch { device_id: TouchDeviceId(1), id: TouchId(finger), phase, pos, force: None }];
            if finger == 0 {
                all.push(Event::PointerMoved(pos));
                if phase != TouchPhase::Move {
                    let (button, pressed) = (PointerButton::Primary, phase == TouchPhase::Start);
                    all.push(Event::PointerButton { pos, button, pressed, modifiers: Default::default() });
                }
            }
            self.frame(ms, all)
        }
    }
    use Tap::{Char, Delete};
    use TouchPhase::{End, Move, Start};

    #[test]
    fn two_thumbs_type_in_the_order_they_land() {
        let mut d = Desk::new();
        let (a, l) = (d.key(Char('a')), d.key(Char('l')));
        assert_eq!(d.touch(0, 0, Start, a), []);
        assert_eq!(d.touch(10, 1, Start, l), [Char('a')]);
        assert_eq!(d.touch(20, 1, End, l), [Char('l')]);
        assert_eq!(d.touch(30, 0, End, a), []);
    }

    #[test]
    fn sliding_corrects_a_letter_and_off_the_keys_cancels_it() {
        let mut d = Desk::new();
        let (a, s) = (d.key(Char('a')), d.key(Char('s')));
        d.touch(0, 0, Start, a);
        d.touch(10, 0, Move, s);
        assert_eq!(d.touch(20, 0, End, s), [Char('s')]);
        d.touch(30, 0, Start, a);
        d.touch(40, 0, Move, pos2(-50.0, -50.0));
        assert_eq!(d.touch(50, 0, End, pos2(-50.0, -50.0)), []);
    }

    #[test]
    fn delete_repeats_while_held_and_stops_when_left() {
        let mut d = Desk::new();
        let (x, a) = (d.key(Delete), d.key(Char('a')));
        assert_eq!(d.touch(0, 0, Start, x), [Delete]);
        assert_eq!(d.frame(200, vec![]), []);
        assert_eq!(d.frame(350, vec![]), [Delete]);
        assert_eq!(d.frame(430, vec![]), [Delete]);
        assert_eq!(d.touch(440, 0, Move, a), []);
        assert_eq!(d.frame(900, vec![]), []);
        assert_eq!(d.touch(910, 0, End, a), []);
    }

    #[test]
    fn a_mouse_types_too() {
        let mut d = Desk::new();
        let pos = d.key(Char('q'));
        let click = |pressed| Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Default::default() };
        assert_eq!(d.frame(0, vec![Event::PointerMoved(pos), click(true)]), []);
        assert_eq!(d.frame(10, vec![click(false)]), [Char('q')]);
    }

    #[test]
    fn every_key_is_reached_by_moving_and_by_touching() {
        for layout in [&SEARCH, &ADDRESS, &FOLDER] {
            assert!(layout.layers.iter().all(|l| l.1.iter().all(|r| r.chars().count() == COLS)));
            let mut b = Board::new(layout);
            assert!(b.len() <= KEYS);
            for i in 0..b.len() {
                assert_eq!(b.under(PANEL, b.rect(i, PANEL.width()).center()), Some(i));
            }
            (b.row, b.col) = (ROWS - 1, 0);
            for i in (ROWS - 1) * COLS..b.len() {
                assert_eq!(b.key(b.row, b.col), i);
                b.act(Act::Right, true, false);
            }
            assert_eq!(b.col, 0);
        }
    }
}
