//! Apps: which workspace an app opens on, and which apps lattice leaves alone. Each is a row
//! with the app's icon and name; clicking one opens what it matches (a file name or pattern,
//! and a window title), for the few that need it.

use std::collections::HashMap;

use rune::{Cursor, El, Image, ImageCache, SurfaceFit, TextEdit, TextStyle, Transition, Tx, col, el, icon, row, text};
use rune_kit::{Combobox, ComboboxOption, ComboboxState, Placement, TextInput};

use super::super::setups::catalog::{self, Program};
use super::super::{Assign, Ignore, S, assign_error, bad_exe, ignore_error};
use crate::mac::{Look, QUICK, form, glyphs, ty};

/// The icons of the apps listed, read as they're first shown.
#[derive(Default)]
pub(in crate::settings) struct AppIcons {
    cache: Option<ImageCache>,
    images: HashMap<String, Image>,
    shown: usize,
}

impl AppIcons {
    pub(super) fn new(wake: rune::Waker) -> AppIcons {
        AppIcons { cache: Some(ImageCache::new(wake)), ..AppIcons::default() }
    }

    fn want(&mut self, program: &str) {
        let Some(cache) = &self.cache else { return };
        let key = program.to_lowercase();
        if self.images.contains_key(&key) {
            return;
        }
        if let Some(bundle) = find(program).and_then(Program::bundle) {
            let image = cache.app_icon(real(bundle), 32.0);
            if rune::is_headless() {
                let _ = image.wait();
            }
            self.images.insert(key, image);
        }
    }

    /// The icon of the app that runs `program`, once it's been read.
    pub(in crate::settings) fn icon(&self, program: &str, size: f32) -> Option<El> {
        let i = self.images.get(&program.trim().to_lowercase()).filter(|i| i.size().is_some())?;
        Some(el().size(size, size).pixels_fit(i.pixels(), SurfaceFit::Fit))
    }

    pub(super) fn arrived(&mut self) -> bool {
        let ready = self.images.values().filter(|i| i.size().is_some()).count();
        std::mem::replace(&mut self.shown, ready) != ready
    }
}

/// `path` without symlinks: Safari's bundle is one, and its icon would wear an alias arrow.
fn real(path: &str) -> std::path::PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| path.into())
}

/// Reads the icons the pane on show needs (Apps, Setups). Called from the window's poll.
pub(super) fn want_icons(s: &mut S) {
    let programs: Vec<&String> = match s.tab {
        1 => s.apps.iter().map(|a| &a.program.text).chain(s.ignores.iter().map(|i| &i.program.text)).collect(),
        2 => s.ed.programs().collect(),
        _ => return,
    };
    let names: Vec<String> = programs.into_iter().map(|t| t.trim().to_string()).filter(|t| !t.is_empty()).collect();
    for n in names {
        s.mac.app_icons.want(&n);
    }
}

fn find(program: &str) -> Option<&'static Program> {
    catalog::programs()?.iter().find(|p| p.exe.eq_ignore_ascii_case(program.trim()))
}

/// What a rule is called: the app's name, or what it matches.
fn title(program: &str, window: &str) -> String {
    let (program, window) = (program.trim(), window.trim());
    match (find(program), program.is_empty(), window.is_empty()) {
        (Some(p), ..) => p.name.clone(),
        (None, true, true) => "New app".into(),
        (None, true, false) => format!("\u{201c}{window}\u{201d}"),
        (None, false, _) => crate::setups::app_label(program),
    }
}

pub(super) fn pane(s: &S, l: &Look, overlays: &mut Vec<El>) -> Vec<El> {
    let max = (s.workspaces.round() as usize).max(1);
    let mut placed: Vec<El> = s.apps.iter().enumerate().map(|(i, a)| assign_row(s, l, i, a, max)).collect();
    placed.push(add(l, "add-app", if placed.is_empty() { "Choose an app to always open in one workspace" } else { "Add an app" }, &s.mac.app_picker, |s| &mut s.mac.app_picker, |s, program| {
        let id = s.next_id;
        s.next_id += 1;
        s.apps.push(Assign { id, origin: None, program: TextEdit::new(program), title: TextEdit::new(""), ws: 1 });
        // Open, so it isn't saved (and its windows moved) before its workspace is picked.
        s.mac.app_open = Some(id);
    }, overlays));
    let mut left: Vec<El> = s.ignores.iter().enumerate().map(|(i, g)| ignore_row(s, l, i, g)).collect();
    left.push(add(l, "add-ignored", if left.is_empty() { "Choose an app lattice shouldn\u{2019}t arrange" } else { "Add an app" }, &s.mac.ignore_picker, |s| &mut s.mac.ignore_picker, |s, program| {
        let id = s.next_id;
        s.next_id += 1;
        s.ignores.push(Ignore { id, origin: None, program: TextEdit::new(program), title: TextEdit::new("") });
        s.mac.app_open = program.is_empty().then_some(id);
    }, overlays));
    let mut out = vec![
        form::section(l, "placed", "Open in a workspace", Some("These apps\u{2019} windows go to their workspace as they open."), placed),
        form::section(l, "left", "Leave alone", Some("lattice never moves or hides these."), left),
    ];
    if s.other_rules > 0 {
        let n = s.other_rules;
        let more = if n == 1 { "1 more rule is".to_string() } else { format!("{n} more rules are") };
        out.push(text(format!("{more} in the settings file.")).font(ty::CAPTION).color(l.secondary));
    }
    out
}

/// The row that adds an app: a picker over what's installed.
fn add(
    l: &Look,
    key: &'static str,
    label: &str,
    state: &ComboboxState,
    access: fn(&mut S) -> &mut ComboboxState,
    chosen: fn(&mut S, &str),
    overlays: &mut Vec<El>,
) -> El {
    const OTHER: &str = "__other__";
    let mut options = Vec::new();
    if state.is_open() {
        match catalog::programs() {
            Some(all) => options.extend(all.iter().enumerate().map(|(i, p)| ComboboxOption::new(i.to_string(), p.name.clone()))),
            None => {
                let mut o = ComboboxOption::new("__loading__", "Finding apps…");
                o.disabled = true;
                options.push(o);
            }
        }
    }
    options.push(ComboboxOption::new(OTHER, "Something else…"));
    let trigger = row()
        .w_full()
        .h(44.0)
        .px(14.0)
        .gap(12.0)
        .center_y()
        .cursor(Cursor::Pointer)
        .hover_group()
        .child(row().size(24.0, 24.0).center().radius(7.0).fill(l.control).child(icon(&glyphs::PLUS, 11.0).color(l.secondary)))
        .child(text(label.to_string()).font(ty::BODY).color(l.secondary).group_color(l.text));
    Combobox::new(key, state, &options, access)
        .label("Add an app")
        .search_placeholder("Search apps…")
        .width(260.0)
        .max_height(300.0)
        .placement(Placement::BottomStart)
        .trigger(trigger)
        .on_choose(move |s: &mut S, id: &str, _: &mut Tx| {
            access(s).close();
            let program = if id == OTHER { Some("") } else { id.parse::<usize>().ok().and_then(|i| catalog::programs()?.get(i)).map(|p| p.exe.as_str()) };
            if let Some(p) = program {
                chosen(s, p);
            }
        })
        .build(&l.kit, overlays)
        .w_full()
}

fn badge(s: &S, l: &Look, program: &str, name: &str) -> El {
    match s.mac.app_icons.icon(program, 24.0) {
        Some(icon) => icon,
        None => {
            let c = name.chars().find(|c| c.is_alphanumeric()).map_or("·".to_string(), |c| c.to_uppercase().to_string());
            row().size(24.0, 24.0).center().radius(7.0).fill(l.control).child(text(c).font(TextStyle::new(12.0, 600.0)).color(l.secondary))
        }
    }
}

/// The parts both kinds of row share: icon, name and what narrows it, `end`, and, open, what
/// it matches.
#[allow(clippy::too_many_arguments)]
fn rule(s: &S, l: &Look, id: u64, program: &TextEdit, window: &TextEdit, end: El, error: Option<String>, fields: impl FnOnce() -> El) -> El {
    let open = s.mac.app_open == Some(id);
    let name = title(&program.text, &window.text);
    let narrowed = (!program.text.trim().is_empty() && !window.text.trim().is_empty()).then(|| format!("Windows titled \u{201c}{}\u{201d}", window.text.trim()));
    let mut words = col().gap(1.0).grow(1.0).shrink().child(text(name.clone()).font(ty::BODY_MEDIUM).color(l.text).truncate());
    if let Some(n) = narrowed {
        words = words.child(text(n).font(ty::CAPTION).color(l.secondary).truncate());
    }
    let head = row()
        .key("head")
        .w_full()
        .min_h(44.0)
        .px(14.0)
        .py(7.0)
        .gap(12.0)
        .center_y()
        .hover_fill(l.control)
        .child(
            row()
                .key("open")
                .role("button")
                .expanded(open)
                .label(format!("Edit {name}"))
                .hit()
                .cursor(Cursor::Pointer)
                .grow(1.0)
                .shrink()
                .gap(12.0)
                .center_y()
                .on_press_tx(move |s: &mut S, tx: &mut Tx| {
                    s.mac.app_open = if s.mac.app_open == Some(id) { None } else { Some(id) };
                    tx.motion(QUICK);
                })
                .child(badge(s, l, &program.text, &name))
                .child(words),
        )
        .child(end);
    let mut out = form::fold(col().key(format!("rule-{id}")).w_full()).child(head);
    if open {
        out = out.child(col().key("fields").w_full().px(14.0).pl(50.0).pb(12.0).gap(8.0).transition(Transition::opacity()).child(fields()));
    }
    if let Some(e) = error {
        out = out.child(text(e).font(ty::CAPTION).color(l.orange).pl(50.0).pr(14.0).pb(10.0).wrap());
    }
    out
}

fn field(l: &Look, label: &str, input: El) -> El {
    row().w_full().gap(12.0).center_y().child(text(label.to_string()).font(ty::CAPTION).color(l.secondary).w(84.0)).child(input.grow(1.0).shrink())
}

/// What a rule matches, as text, and removing it.
fn fields(l: &Look, program: &TextEdit, window: &TextEdit, remove: impl Fn(&mut S) + 'static, on_program: impl for<'a> Fn(&'a mut S) -> &'a mut TextEdit + 'static, on_window: impl for<'a> Fn(&'a mut S) -> &'a mut TextEdit + 'static) -> El {
    let program_field = TextInput::new(program).label("Program").placeholder("Safari, or a pattern like *Helper*").width(None).invalid(bad_exe(&program.text)).on_edit(on_program).on_submit(|s: &mut S, _| s.mac.app_open = None).build(&l.kit);
    let window_field = TextInput::new(window).label("Window title").placeholder("Any window").width(None).on_edit(on_window).on_submit(|s: &mut S, _| s.mac.app_open = None).build(&l.kit);
    col()
        .w_full()
        .gap(8.0)
        .child(field(l, "Program", program_field))
        .child(field(l, "Window title", window_field))
        .child(
            row()
                .w_full()
                .pl(96.0)
                .gap(12.0)
                .center_y()
                .child(text("* stands for anything. A program with a / is matched by its whole path.").font(ty::CAPTION).color(l.secondary).grow(1.0).shrink().wrap())
                .child(form::button(l, "remove", "Remove", form::Weight::Quiet, move |s: &mut S, _| {
                    remove(s);
                    s.mac.app_open = None;
                }))
                .child(form::button(l, "done", "Done", form::Weight::Plain, |s: &mut S, tx| {
                    s.mac.app_open = None;
                    tx.motion(QUICK);
                })),
        )
}

fn assign_row(s: &S, l: &Look, i: usize, a: &Assign, max: usize) -> El {
    let end = row()
        .key("ws")
        .gap(10.0)
        .center_y()
        .child(text("Workspace").font(ty::CAPTION).color(l.secondary))
        .child(form::stepper(l, "workspace", a.ws, (1, max), move |s: &mut S, n| {
            if let Some(a) = s.apps.get_mut(i) {
                a.ws = n;
            }
        }));
    let id = a.id;
    rule(s, l, id, &a.program, &a.title, end, assign_error(a, max), || {
        fields(l, &a.program, &a.title, move |s| s.apps.retain(|a| a.id != id), move |s| &mut s.apps[i].program, move |s| &mut s.apps[i].title)
    })
}

fn ignore_row(s: &S, l: &Look, i: usize, g: &Ignore) -> El {
    let id = g.id;
    rule(s, l, id, &g.program, &g.title, el(), ignore_error(g), || {
        fields(l, &g.program, &g.title, move |s| s.ignores.retain(|g| g.id != id), move |s| &mut s.ignores[i].program, move |s| &mut s.ignores[i].title)
    })
}
