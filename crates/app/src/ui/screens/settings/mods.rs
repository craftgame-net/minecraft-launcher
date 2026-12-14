//! Mods tab: server card, required and optional mod lists, the Modrinth
//! section (search, managed mods, ignored jars) and shaderpacks.

use std::time::Duration;

use gpui::{
    Animation, AnimationExt, AnyElement, Context, CursorStyle, ElementId, ExternalPaths,
    IntoElement, MouseButton, ParentElement, SharedString, Styled, div, prelude::*, px,
};

use crate::ui::app::Launcher;
use crate::ui::backend::UiAction;
use crate::ui::model::*;
use crate::ui::motion::{self, HoverFade};
use crate::ui::screens::mod_icon;
use crate::ui::widgets::icons::{Icon, icon};
use crate::ui::widgets::{ButtonKind, button, card, icon_action, ring, toggle};
use crate::ui::{strings, theme};

/// Height of the compact buttons in the Modrinth lists.
const SMALL_BUTTON: f32 = 30.0;
/// Square icon-only action buttons (hit area at least 36 px).
const ICON_BUTTON: f32 = 36.0;

/// Label line above a thin accent bar.
fn progress_bar(label: &str, percent: u8) -> AnyElement {
    div()
        .flex()
        .flex_col()
        .gap(px(theme::SP1))
        .child(
            div()
                .truncate()
                .text_size(px(theme::TEXT_CAPTION))
                .text_color(theme::text_dim())
                .child(SharedString::from(format!("{label} · {percent}%"))),
        )
        .child(crate::ui::widgets::progress_bar("mods-bar", percent, 6.))
        .into_any_element()
}

fn toggle_mod(list: &mut [ModEntry], id: &str) -> bool {
    for entry in list {
        if entry.id == id {
            if !entry.required {
                entry.enabled = !entry.enabled;
            }
            return true;
        }
        if toggle_mod(&mut entry.children, id) {
            return true;
        }
    }
    false
}

fn listed_in(list: &[ModEntry], project_id: &str) -> bool {
    list.iter()
        .any(|e| e.project_id.as_deref() == Some(project_id) || listed_in(&e.children, project_id))
}

impl Launcher {
    pub(super) fn tab_mods(&self, cx: &mut Context<Self>) -> AnyElement {
        let mut required = self.mod_rows(&self.model.settings.required_mods, false, true, cx);
        required.extend(self.modrinth_rows(true, cx));
        let mut extra = self.mod_rows(&self.model.settings.optional_mods, false, true, cx);
        extra.extend(self.modrinth_rows(false, cx));
        div()
            .flex()
            .flex_col()
            .child(self.tab_header(
                strings::ejs("settings.tabModsHeaderText"),
                Some(strings::ejs("settings.tabModsHeaderDesc")),
            ))
            .child(self.selected_server_card(cx))
            .child(self.shaderpacks(cx))
            .child(self.extra_mods_group(extra, cx))
            .when(!required.is_empty(), |d| {
                d.child(self.mods_section(strings::ejs("settings.requiredMods"), required))
            })
            .when(!self.model.modrinth.ignored.is_empty(), |d| {
                d.child(self.modrinth_ignored_group())
            })
            .into_any_element()
    }

    // ----- Modrinth -----

    /// One section: Modrinth search, then the rows of the optional server
    /// mods and of the mods installed from the launcher.
    fn extra_mods_group(&self, rows: Vec<AnyElement>, cx: &mut Context<Self>) -> AnyElement {
        let mut body = self.modrinth_search_card(cx);
        if !rows.is_empty() {
            let mut list = div().flex().flex_col();
            for row in rows {
                list = list.child(row);
            }
            body = body.child(list);
        }
        self.group(
            Some(strings::ejs("settings.optionalMods")),
            body.into_any_element(),
        )
    }

    fn modrinth_search_card(&self, cx: &mut Context<Self>) -> gpui::Div {
        let m = &self.model.modrinth;
        let busy = m.progress.is_some();
        let mut body = card().gap(px(theme::SP3));
        let Some(target) = &m.target else {
            body = body.child(
                self.hint(div())
                    .child(SharedString::from(strings::MR_NO_TARGET)),
            );
            return body;
        };
        body = body
            .child(
                self.hint(div().truncate())
                    .child(SharedString::from(format!(
                        "{}: {}",
                        strings::MR_FOR,
                        target.label()
                    ))),
            )
            .child(self.modrinth_input.clone());

        if let Some(progress) = &m.progress {
            body = body.child(progress_bar(&progress.label, progress.percent));
        }
        if let Some(error) = &m.error {
            body = body.child(
                div()
                    .px(px(theme::SP3))
                    .py(px(theme::SP2))
                    .rounded(px(theme::RADIUS_SM))
                    .bg(theme::danger_wash())
                    .text_size(px(theme::TEXT_CAPTION))
                    .line_height(px(16.))
                    .text_color(theme::danger())
                    .child(SharedString::from(error.clone())),
            );
        }

        let query_empty = self.modrinth_input.read(cx).text().trim().is_empty();
        if m.hits.is_empty() && !query_empty {
            let text = if m.searching {
                strings::MR_SEARCHING
            } else if m.error.is_some() {
                ""
            } else {
                strings::MR_NOTHING_FOUND
            };
            body = body.child(
                self.hint(div().py(px(theme::SP2)))
                    .child(SharedString::from(text)),
            );
        }
        let mut list = div().flex().flex_col().opacity(
            1.0 - 0.5
                * motion::animate(
                    &ElementId::from("mr-list"),
                    "dim",
                    f32::from(u8::from(m.searching)),
                    theme::MOTION_BASE,
                ),
        );
        for (index, hit) in m.hits.iter().enumerate() {
            let installed = m.installed.iter().any(|e| e.project_id == hit.project_id);
            let id = hit.project_id.clone();
            let action = if installed {
                // Installed: a plain accent check, not clickable.
                div()
                    .id(("mr-hit", index))
                    .w(px(ICON_BUTTON))
                    .h(px(ICON_BUTTON))
                    .flex()
                    .flex_none()
                    .items_center()
                    .justify_center()
                    .child(icon(Icon::Check, 18., 18., theme::accent_text()))
            } else if busy {
                icon_action(
                    ("mr-hit", index),
                    Icon::Download,
                    ButtonKind::Secondary,
                    false,
                    ICON_BUTTON,
                )
            } else {
                icon_action(
                    ("mr-hit", index),
                    Icon::Download,
                    ButtonKind::Secondary,
                    true,
                    ICON_BUTTON,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.model.modrinth.error = None;
                    this.send(UiAction::ModrinthInstall(id.clone()));
                    cx.notify();
                }))
            };
            let fade_id = ElementId::from(SharedString::from(format!("mr-hit-{}", hit.project_id)));
            let delay = Duration::from_millis(30 * index.min(8) as u64);
            list = list.child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(theme::SP3))
                    .py(px(theme::SP3))
                    .child(mod_icon(&hit.title, hit.icon_url.as_deref()))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_w(px(0.))
                            .gap(px(2.))
                            .child({
                                let url = format!("https://modrinth.com/mod/{}", hit.project_id);
                                div()
                                    .id(("mr-title", index))
                                    .truncate()
                                    .cursor_pointer()
                                    .text_size(px(theme::TEXT_BODY))
                                    .font_weight(theme::WEIGHT_STRONG)
                                    .hover(|s| s.text_color(theme::accent()).underline())
                                    .on_click(move |_, _, cx| cx.open_url(&url))
                                    .child(SharedString::from(hit.title.clone()))
                            })
                            .child(
                                div()
                                    .truncate()
                                    .text_size(px(theme::TEXT_CAPTION))
                                    .text_color(theme::text_dim())
                                    .child(SharedString::from(format!(
                                        "{} · {} {}",
                                        hit.author,
                                        format_downloads(hit.downloads),
                                        strings::MR_DOWNLOADS
                                    ))),
                            )
                            .child(
                                div()
                                    .line_clamp(2)
                                    .text_ellipsis()
                                    .text_size(px(theme::TEXT_CAPTION))
                                    .line_height(px(15.))
                                    .text_color(theme::text_faint())
                                    .child(SharedString::from(hit.description.clone())),
                            ),
                    )
                    .child(action)
                    .with_animation(
                        fade_id,
                        Animation::new(theme::MOTION_BASE + delay),
                        move |el, t| {
                            let total = (theme::MOTION_BASE + delay).as_secs_f32();
                            let p = (t * total - delay.as_secs_f32())
                                / theme::MOTION_BASE.as_secs_f32();
                            el.opacity(motion::ease_out(p))
                        },
                    ),
            );
        }
        body.child(list)
    }

    /// Rows of the Modrinth mods: the ones the server requires
    /// (`locked`) or the ones the user installed.
    fn modrinth_rows(&self, locked_only: bool, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let m = &self.model.modrinth;
        let busy = m.progress.is_some();
        let mut rows = Vec::new();
        for (index, entry) in m.installed.iter().enumerate() {
            if entry.server != locked_only {
                continue;
            }
            // Already listed from the distribution (same Modrinth project).
            if locked_only && listed_in(&self.model.settings.required_mods, &entry.project_id) {
                continue;
            }

            let locked = entry.server;
            let update = entry.update.is_some() && !locked;
            let mut chips = Vec::new();
            let mut badges = Vec::new();
            if let Some(next) = entry.update.as_deref().filter(|_| update) {
                let text = if next.is_empty() {
                    strings::MR_UPDATE_BADGE.to_owned()
                } else {
                    format!("\u{2192} v{}", next.split('+').next().unwrap_or(next))
                };
                chips.push(update_chip(text).into_any_element());
            }
            if entry.modified {
                chips.push(warn_tag(strings::MR_MODIFIED).into_any_element());
            }
            if entry.dependency {
                badges.push(tag(strings::MR_DEPENDENCY).into_any_element());
            }
            if locked {
                badges.insert(0, lock_mark());
            }

            let mut buttons = div()
                .flex()
                .flex_row()
                .flex_none()
                .items_center()
                .justify_end()
                .gap(px(theme::SP2));
            if update {
                let id = entry.project_id.clone();
                let update = icon_action(
                    ("mr-update", index),
                    Icon::Refresh,
                    ButtonKind::Primary,
                    !busy,
                    ICON_BUTTON,
                );
                buttons = buttons.child(if busy {
                    update
                } else {
                    update.on_click(cx.listener(move |this, _, _, cx| {
                        this.model.modrinth.error = None;
                        this.send(UiAction::ModrinthUpdate(id.clone()));
                        cx.notify();
                    }))
                });
            }
            let confirming = self.modrinth_confirm.as_deref() == Some(entry.project_id.as_str());
            if !confirming && !locked {
                let id = entry.project_id.clone();
                let has_dependents = !entry.dependents.is_empty();
                let remove = icon_action(
                    ("mr-remove", index),
                    Icon::Trash,
                    ButtonKind::Danger,
                    !busy,
                    ICON_BUTTON,
                );
                buttons = buttons.child(if busy {
                    remove
                } else {
                    remove.on_click(cx.listener(move |this, _, _, cx| {
                        if has_dependents {
                            this.modrinth_confirm = Some(id.clone());
                        } else {
                            this.model.modrinth.error = None;
                            this.send(UiAction::ModrinthUninstall(id.clone()));
                        }
                        cx.notify();
                    }))
                });
            }

            let actions = (!confirming && !locked).then(|| buttons.into_any_element());
            let head = mod_line(
                None,
                &entry.title,
                entry.icon_url.as_deref(),
                short_version(&entry.version),
                badges,
                chips,
                actions,
            );
            let mut row = div().flex().flex_col().gap(px(theme::SP2)).child(head);
            if confirming {
                let id = entry.project_id.clone();
                row =
                    row.child(self.hint(div()).text_color(theme::warning()).child(
                        SharedString::from(strings::mr_dependents_warning(&entry.dependents)),
                    ))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .justify_end()
                            .gap(px(theme::SP2))
                            .child(
                                button(
                                    ("mr-cancel", index),
                                    strings::MR_CANCEL,
                                    ButtonKind::Secondary,
                                    true,
                                )
                                .h(px(SMALL_BUTTON))
                                .on_click(cx.listener(
                                    |this, _, _, cx| {
                                        this.modrinth_confirm = None;
                                        cx.notify();
                                    },
                                )),
                            )
                            .child(
                                button(
                                    ("mr-confirm", index),
                                    strings::MR_UNINSTALL_ANYWAY,
                                    ButtonKind::Danger,
                                    !busy,
                                )
                                .h(px(SMALL_BUTTON))
                                .when(!busy, |b| {
                                    b.on_click(cx.listener(move |this, _, _, cx| {
                                        this.modrinth_confirm = None;
                                        this.model.modrinth.error = None;
                                        this.send(UiAction::ModrinthUninstall(id.clone()));
                                        cx.notify();
                                    }))
                                }),
                            ),
                    );
            }
            rows.push(row.into_any_element());
        }
        rows
    }

    fn modrinth_ignored_group(&self) -> AnyElement {
        let m = &self.model.modrinth;
        let mut body = card().gap(px(theme::SP2)).child(
            self.hint(div())
                .child(SharedString::from(strings::MR_IGNORED_NOTE)),
        );
        for jar in &m.ignored {
            let reason = match jar.reason {
                IgnoredReason::Unknown => strings::MR_IGNORED_UNKNOWN,
                IgnoredReason::Modified => strings::MR_IGNORED_MODIFIED,
            };
            body = body.child(
                div()
                    .flex()
                    .flex_col()
                    .py(px(theme::SP1))
                    .child(
                        div()
                            .truncate()
                            .text_size(px(theme::TEXT_BODY))
                            .child(SharedString::from(jar.file.clone())),
                    )
                    .child(
                        div()
                            .text_size(px(theme::TEXT_CAPTION))
                            .text_color(theme::warning())
                            .child(SharedString::from(reason)),
                    ),
            );
        }
        self.group(
            Some(strings::MR_IGNORED_TITLE.to_owned()),
            body.into_any_element(),
        )
    }

    fn mod_rows(
        &self,
        list: &[ModEntry],
        sub: bool,
        parent_enabled: bool,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        list.iter()
            .map(|entry| {
                let id = entry.id.clone();
                let switch = toggle(
                    SharedString::from(format!("mod-{}", entry.id)),
                    entry.enabled,
                    entry.required,
                )
                .when(!entry.required, |t| {
                    t.on_click(cx.listener(move |this, _, _, cx| {
                        let settings = &mut this.model.settings;
                        if !toggle_mod(&mut settings.required_mods, &id) {
                            toggle_mod(&mut settings.optional_mods, &id);
                        }
                        cx.notify();
                    }))
                });
                let mut badges = Vec::new();
                if entry.required {
                    badges.push(lock_mark());
                }
                if entry.dependency {
                    badges.push(tag(strings::MR_DEPENDENCY).into_any_element());
                }
                let line = mod_line(
                    (!entry.required).then(|| switch.into_any_element()),
                    &entry.name,
                    entry.icon_url.as_deref(),
                    short_version(&entry.version),
                    badges,
                    Vec::new(),
                    None,
                )
                .when(!parent_enabled, |d| d.opacity(0.5));
                let mut row = div().flex().flex_col().child(line);
                if !entry.children.is_empty() {
                    let children =
                        self.mod_rows(&entry.children, true, parent_enabled && entry.enabled, cx);
                    row = row.child(
                        div()
                            .ml(px(20.))
                            .pl(px(3.))
                            .border_l_1()
                            .border_color(theme::hairline())
                            .flex()
                            .flex_col()
                            .children(children),
                    );
                }
                let _ = sub;
                row.into_any_element()
            })
            .collect()
    }

    fn mods_section(&self, title: String, rows: Vec<AnyElement>) -> AnyElement {
        let mut inner = card().px(px(theme::SP4)).py(px(theme::SP2));
        for row in rows {
            inner = inner.child(row);
        }
        self.group(Some(title), inner.into_any_element())
    }

    fn shaderpacks(&self, cx: &mut Context<Self>) -> AnyElement {
        let shaders = &self.model.settings.shaders;
        let selected_label = shaders
            .selected
            .clone()
            .unwrap_or_else(|| strings::ejs("settings.selectShaderpack"));
        let open = self.shader_open;

        let mut options = div()
            .absolute()
            .top(px(theme::CONTROL_HEIGHT + theme::SP1))
            .left_0()
            .w_full()
            .max_h(px(150.))
            .overflow_hidden()
            .p(px(theme::SP1))
            .bg(theme::hex(0x1b1b1a))
            .rounded(px(theme::RADIUS_MD))
            .shadow(vec![
                gpui::BoxShadow::new(px(0.), px(8.), theme::black(0.5)).blur_radius(px(24.)),
            ]);
        let mut entries: Vec<(Option<String>, String)> = vec![(None, "Off (Default)".to_owned())];
        entries.extend(shaders.options.iter().map(|o| (Some(o.clone()), o.clone())));
        for (index, (value, label)) in entries.into_iter().enumerate() {
            let is_selected = value == shaders.selected;
            let shader_id = ElementId::from(("shader-option", index));
            options = options.child(
                div()
                    .id(shader_id.clone())
                    .h(px(32.))
                    .px(px(theme::SP3))
                    .flex()
                    .items_center()
                    .rounded(px(theme::RADIUS_SM))
                    .truncate()
                    .text_size(px(theme::TEXT_BODY))
                    .cursor(CursorStyle::PointingHand)
                    .when(is_selected, |d| d.text_color(theme::accent_text()))
                    .fade_bg(
                        &shader_id,
                        if is_selected {
                            theme::accent_wash()
                        } else {
                            gpui::transparent_black()
                        },
                        theme::hover_overlay(),
                    )
                    .active(|s| s.bg(theme::pressed_overlay()))
                    .child(SharedString::from(label))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, _, cx| {
                            this.model.settings.shaders.selected = value.clone();
                            this.shader_open = false;
                            cx.stop_propagation();
                            cx.notify();
                        }),
                    ),
            );
        }

        let plus_id = ElementId::from("shader-plus");
        let plus = div()
            .id(plus_id.clone())
            .w(px(theme::CONTROL_HEIGHT))
            .h(px(theme::CONTROL_HEIGHT))
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(theme::RADIUS_SM))
            .cursor(CursorStyle::PointingHand)
            .focusable()
            .tab_stop(true)
            .focus_visible(|s| s.shadow(ring()))
            .fade_bg(&plus_id, theme::field(), theme::field_hover())
            .active(|s| s.bg(theme::pressed_overlay()))
            .child(icon(Icon::Plus, 16., 16., theme::text()))
            .drag_over::<ExternalPaths>(|s, _, _, _| s.bg(theme::accent_wash()))
            .on_drop(cx.listener(|this, paths: &ExternalPaths, _, cx| {
                this.send(UiAction::ImportShaderpacks(paths.paths().to_vec()));
                cx.notify();
            }))
            .on_click(cx.listener(|this, _, _, _| this.send(UiAction::OpenShaderpacksFolder)));

        let select_id = ElementId::from("shader-select");
        let select = div()
            .relative()
            .flex_1()
            .min_w(px(0.))
            .child(
                div()
                    .id(select_id.clone())
                    .h(px(theme::CONTROL_HEIGHT))
                    .px(px(theme::SP3))
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap(px(theme::SP2))
                    .rounded(px(theme::RADIUS_SM))
                    .text_size(px(theme::TEXT_BODY))
                    .cursor(CursorStyle::PointingHand)
                    .focusable()
                    .tab_stop(true)
                    .focus_visible(|s| s.shadow(ring()))
                    .fade_bg(
                        &select_id,
                        if open {
                            theme::field_hover()
                        } else {
                            theme::field()
                        },
                        theme::field_hover(),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .truncate()
                            .child(SharedString::from(selected_label)),
                    )
                    .child(icon(Icon::Chevron, 14., 14., theme::text_dim()))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, _, cx| {
                            this.shader_open = !this.shader_open;
                            cx.stop_propagation();
                            cx.notify();
                        }),
                    ),
            )
            .when(open, |d| d.child(gpui::deferred(options).with_priority(1)));

        let desc = strings::ejs("settings.shaderpackDesc");
        let body = card()
            .gap(px(theme::SP3))
            .when(!desc.is_empty(), |d| {
                d.child(self.hint(div()).child(SharedString::from(desc)))
            })
            .child(
                div()
                    .flex()
                    .flex_row()
                    .gap(px(theme::SP2))
                    .child(select)
                    .child(plus),
            );
        self.group(
            Some(strings::ejs("settings.shaderpacks")),
            body.into_any_element(),
        )
    }
}

/// Small neutral tag next to a title.
fn tag(text: &'static str) -> gpui::Div {
    div()
        .flex_none()
        .px(px(theme::SP2))
        .h(px(18.))
        .flex()
        .items_center()
        .rounded(px(theme::RADIUS_PILL))
        .bg(theme::surface())
        .text_size(px(theme::TEXT_CAPTION))
        .text_color(theme::text_faint())
        .whitespace_nowrap()
        .child(SharedString::from(text))
}

/// Muted lock after the name of a mod the server requires.
fn lock_mark() -> AnyElement {
    div()
        .flex_none()
        .child(icon(Icon::Lock, 13., 13., theme::text_faint()))
        .into_any_element()
}

/// Warning chip (same shape as [`tag`]).
fn warn_tag(text: &'static str) -> gpui::Div {
    tag(text).text_color(theme::warning())
}

/// Accent chip for an available update.
fn update_chip(text: String) -> gpui::Div {
    div()
        .min_w(px(36.))
        .max_w(px(104.))
        .overflow_hidden()
        .text_ellipsis()
        .px(px(theme::SP2))
        .h(px(18.))
        .flex()
        .items_center()
        .rounded(px(theme::RADIUS_PILL))
        .bg(theme::accent_wash())
        .text_size(px(theme::TEXT_CAPTION))
        .font_weight(theme::WEIGHT_STRONG)
        .text_color(theme::accent_text())
        .whitespace_nowrap()
        .child(SharedString::from(text))
}

/// One mod row on a fixed grid: icon | name over version and chips
/// (never wraps) | optional action cluster or toggle on the right.
fn mod_line(
    toggle: Option<AnyElement>,
    name: &str,
    icon_url: Option<&str>,
    version: String,
    badges: Vec<AnyElement>,
    chips: Vec<AnyElement>,
    actions: Option<AnyElement>,
) -> gpui::Div {
    let mut meta = div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(theme::SP2))
        .overflow_hidden()
        .whitespace_nowrap()
        .text_size(px(theme::TEXT_CAPTION))
        .child(
            div()
                .flex_none()
                .max_w(px(150.))
                .truncate()
                .text_color(theme::text_faint())
                .child(SharedString::from(version)),
        );
    for chip in chips {
        meta = meta.child(chip);
    }
    let mut title = div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(theme::SP2))
        .child(
            div()
                .min_w(px(0.))
                .truncate()
                .text_size(px(theme::TEXT_BODY))
                .child(SharedString::from(name.to_owned())),
        );
    for badge in badges {
        title = title.child(badge);
    }
    div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(theme::SP3))
        .min_h(px(40. + 2. * theme::SP2))
        .py(px(theme::SP2))
        .child(div().flex_none().child(mod_icon(name, icon_url)))
        .child(
            div()
                .flex()
                .flex_col()
                .flex_1()
                .min_w(px(0.))
                .child(title)
                .child(meta),
        )
        .children(actions)
        .children(toggle)
}

/// `v` + the version without the `+build` metadata.
fn short_version(version: &str) -> String {
    format!("v{}", version.split('+').next().unwrap_or(version))
}
