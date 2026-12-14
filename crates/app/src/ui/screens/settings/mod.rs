//! Settings view: sidebar tabs on the left, one scrolling page on
//! the right. The Mods tab lives in `mods.rs`.

mod mods;

use std::path::PathBuf;

use gpui::{
    Animation, AnimationExt, AnyElement, Context, CursorStyle, ElementId, IntoElement, MouseButton,
    MouseDownEvent, ParentElement, PathPromptOptions, Pixels, SharedString, Styled, Window, div,
    prelude::*, px,
};

use super::server_card;
use crate::ui::app::{Launcher, RamSlider};
use crate::ui::backend::UiAction;
use crate::ui::model::*;
use crate::ui::motion::{self, HoverFade};
use crate::ui::widgets::icons::{Icon, icon};
use crate::ui::widgets::slider::{bar_color, slider, value_at};
use crate::ui::widgets::{
    ButtonKind, button, button_with_icon, card, icon_action, link_button, ring, section_label,
};
use crate::ui::{richtext, strings, theme};

const SIDEBAR_WIDTH: f32 = 136.0;

/// Skin box on the account card: the 16x32 figure scaled 3x.
const SKIN_W: f32 = 48.;
const SKIN_H: f32 = 96.;

impl Launcher {
    pub(in crate::ui) fn render_settings(
        &mut self,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let overlay_open = self.model.overlay.is_some();
        let tab = self.model.settings_tab;
        let content = match tab {
            SettingsTab::Account => self.tab_account(cx),
            SettingsTab::Minecraft => self.tab_minecraft(cx),
            SettingsTab::Mods => self.tab_mods(cx),
            SettingsTab::Java => self.tab_java(cx),
            SettingsTab::Launcher => self.tab_launcher(cx),
        };
        div()
            .size_full()
            .flex()
            .flex_row()
            .when(!overlay_open, |d| d.bg(theme::scrim_strong()))
            .child(self.settings_nav(cx))
            .child(
                div()
                    .id(("settings-tab", tab as usize))
                    .flex_1()
                    .min_w(px(0.))
                    .h_full()
                    .overflow_y_scroll()
                    .child(
                        div()
                            .w_full()
                            .px(px(theme::SP6))
                            .pt(px(theme::SP6))
                            .pb(px(theme::SP6))
                            .child(content)
                            .with_animation(
                                ("settings-tab-fade", tab as usize),
                                Animation::new(theme::MOTION_BASE).with_easing(motion::ease_out),
                                |el, t| el.opacity(t),
                            ),
                    ),
            )
            .into_any_element()
    }

    fn settings_nav(&self, cx: &mut Context<Self>) -> AnyElement {
        let current = self.model.settings_tab;
        let mut items = div().flex().flex_col().gap(px(theme::SP1));
        for tab in SettingsTab::ALL {
            let label = match tab {
                SettingsTab::Account => strings::ACCOUNT_TAB.to_owned(),
                SettingsTab::Minecraft => strings::ejs("settings.navMinecraft"),
                SettingsTab::Mods => strings::ejs("settings.navMods"),
                SettingsTab::Java => strings::ejs("settings.navJava"),
                SettingsTab::Launcher => strings::ejs("settings.navLauncher"),
            };
            let selected = tab == current;
            let id = ElementId::from(("nav", tab as usize));
            let sel = motion::animate(
                &id,
                "sel",
                f32::from(u8::from(selected)),
                theme::MOTION_BASE,
            );
            let h = if selected {
                0.0
            } else {
                motion::hover_amount(&id)
            };
            let rest = motion::mix(
                motion::mix(gpui::transparent_black(), theme::hover_overlay(), h),
                theme::white(0.09),
                sel,
            );
            let text = motion::mix(
                motion::mix(theme::text_dim(), theme::text(), h),
                theme::text(),
                sel,
            );
            let mut item = div()
                .id(id.clone())
                .relative()
                .h(px(theme::CONTROL_HEIGHT))
                .px(px(theme::NAV_TEXT_INSET))
                .flex()
                .items_center()
                .rounded(px(theme::RADIUS_SM))
                .text_size(px(theme::TEXT_BODY))
                .bg(rest)
                .text_color(text)
                .when(selected, |d| d.font_weight(theme::WEIGHT_STRONG))
                .child(SharedString::from(label))
                .child(
                    div()
                        .absolute()
                        .left(px(0.))
                        .top(px(10.))
                        .w(px(3.))
                        .h(px(16.))
                        .rounded(px(theme::RADIUS_PILL))
                        .bg(theme::accent())
                        .opacity(sel),
                );
            if !selected {
                item = item
                    .cursor(CursorStyle::PointingHand)
                    .focusable()
                    .tab_stop(true)
                    .focus_visible(|s| s.shadow(ring()))
                    .track_hover(&id)
                    .active(|s| s.bg(theme::pressed_overlay()))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.model.settings_tab = tab;
                        this.shader_open = false;
                        cx.notify();
                    }));
            } else {
                motion::set_hovered(&id, false);
            }
            items = items.child(item);
        }

        let valid = self.settings_valid(cx);
        let mut done = icon_action(
            "settings-done",
            Icon::Save,
            ButtonKind::Primary,
            valid,
            theme::CONTROL_HEIGHT,
        )
        .w_full();
        if valid {
            done = done.on_click(cx.listener(|this, _, _, cx| {
                let settings = this.collect_settings(cx);
                this.send(UiAction::SaveSettings(Box::new(settings)));
                this.set_view(View::Landing);
                cx.notify();
            }));
        }

        div()
            .w(px(SIDEBAR_WIDTH))
            .h_full()
            .flex_none()
            .flex()
            .flex_col()
            .justify_between()
            .p(px(theme::SP3))
            .pt(px(theme::PAGE_MARGIN))
            .bg(theme::black(0.3))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(theme::NAV_HEADING_GAP))
                    .child(
                        div()
                            .px(px(theme::NAV_TEXT_INSET))
                            .truncate()
                            .text_size(px(theme::TEXT_LEAD))
                            .font_weight(theme::WEIGHT_BOLD)
                            .child(SharedString::from(strings::ejs("settings.navHeaderText"))),
                    )
                    .child(items),
            )
            .child(done)
            .into_any_element()
    }

    // ----- shared building blocks -----

    fn tab_header(&self, title: String, desc: Option<String>) -> AnyElement {
        let desc = desc.filter(|d| !d.is_empty());
        div()
            .flex()
            .flex_col()
            .gap(px(theme::SP1))
            .mb(px(theme::SP6))
            .child(
                div()
                    .text_size(px(theme::TEXT_TITLE))
                    .font_family(theme::font_heading())
                    .font_weight(theme::WEIGHT_BOLD)
                    .child(SharedString::from(title)),
            )
            .when_some(desc, |d, desc| {
                d.child(
                    div()
                        .text_size(px(theme::TEXT_BODY))
                        .line_height(px(18.))
                        .text_color(theme::text_dim())
                        .child(SharedString::from(desc)),
                )
            })
            .into_any_element()
    }

    /// A titled group: small label above a card.
    fn group(&self, title: Option<String>, body: AnyElement) -> AnyElement {
        div()
            .flex()
            .flex_col()
            .mb(px(theme::SP6))
            .when_some(title, |d, t| d.child(section_label(t)))
            .child(body)
            .into_any_element()
    }

    /// Card holding aligned label/control rows.
    fn rows_card(&self, rows: Vec<AnyElement>) -> AnyElement {
        let mut inner = card().px(px(theme::SP4)).py(px(theme::SP1));
        for row in rows {
            inner = inner.child(row);
        }
        inner.into_any_element()
    }

    /// One row: title and optional description on the left, control on the right.
    fn field_row(&self, title: String, desc: Option<String>, control: AnyElement) -> AnyElement {
        div()
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .gap(px(theme::SP4))
            .py(px(theme::SP3))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w(px(0.))
                    .gap(px(theme::SP1))
                    .child(
                        div()
                            .text_size(px(theme::TEXT_BODY))
                            .font_weight(theme::WEIGHT_STRONG)
                            .child(SharedString::from(title)),
                    )
                    .when_some(desc, |d, desc| {
                        d.child(
                            div()
                                .text_size(px(theme::TEXT_CAPTION))
                                .text_color(theme::text_dim())
                                .child(SharedString::from(desc)),
                        )
                    }),
            )
            .child(div().flex_none().child(control))
            .into_any_element()
    }

    /// Helper text under a control.
    fn hint(&self, el: gpui::Div) -> gpui::Div {
        el.text_size(px(theme::TEXT_CAPTION))
            .line_height(px(16.))
            .text_color(theme::text_dim())
    }

    fn selected_server_card(&self, cx: &mut Context<Self>) -> AnyElement {
        let server = self.model.landing.selected().cloned();
        let body = match server {
            Some(server) => server_card(&server, Some(self.model.landing.status)),
            None => div()
                .flex_1()
                .text_color(theme::text_dim())
                .child(SharedString::from(strings::ejs(
                    "landing.launchButtonPlaceholder",
                )))
                .into_any_element(),
        };
        div()
            .mb(px(theme::SP6))
            .child(
                card()
                    .flex_row()
                    .items_center()
                    .gap(px(theme::SP3))
                    .child(body)
                    .when(self.model.landing.servers.len() > 1, |d| {
                        d.child(
                            button(
                                "switch-server",
                                strings::ejs("settings.switchServerButton"),
                                ButtonKind::Secondary,
                                true,
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.open_server_select();
                                cx.notify();
                            })),
                        )
                    }),
            )
            .into_any_element()
    }

    // ----- Account -----

    /// The profiles of the account as radio rows; a click on another one
    /// switches to it.
    fn profile_list(&self, profiles: &[ProfileInfo], cx: &mut Context<Self>) -> AnyElement {
        let mut list = div()
            .flex()
            .flex_col()
            .gap(px(theme::SP1))
            .mt(px(theme::SP1));
        // With one profile there is nothing to choose: the row is plain.
        let single = profiles.len() < 2;
        for profile in profiles {
            let id = profile.id.clone();
            let selected = profile.selected && !single;
            let radio = div()
                .w(px(20.))
                .h(px(20.))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(theme::RADIUS_PILL))
                .border_1()
                .when(selected, |d| {
                    d.bg(theme::accent()).border_color(theme::accent())
                })
                .when(!selected, |d| d.border_color(theme::white(0.22)))
                .when(selected, |d| {
                    d.child(icon(Icon::Check, 12., 12., gpui::white()))
                });
            let mut row = div()
                .id(SharedString::from(format!("profile-{}", profile.id)))
                .w_full()
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .gap(px(theme::SP3))
                .px(px(theme::SP3))
                .h(px(theme::CONTROL_HEIGHT))
                .rounded(px(theme::RADIUS_SM))
                .border_1()
                .text_size(px(theme::TEXT_BODY))
                .child(
                    div()
                        .min_w(px(0.))
                        .truncate()
                        .when(selected, |d| d.font_weight(theme::WEIGHT_STRONG))
                        .child(SharedString::from(profile.name.clone())),
                )
                .when(!single, |d| d.child(radio));
            row = if selected {
                row.bg(theme::accent_wash()).border_color(theme::accent())
            } else if single {
                row.bg(theme::field())
                    .border_color(gpui::transparent_black())
                    .text_color(theme::text_dim())
            } else {
                row.bg(theme::field())
                    .border_color(gpui::transparent_black())
                    .cursor(CursorStyle::PointingHand)
                    .hover(|s| s.bg(theme::field_hover()))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.send(UiAction::SwitchProfile(id.clone()));
                        cx.notify();
                    }))
            };
            list = list.child(row);
        }
        list.into_any_element()
    }

    fn tab_account(&self, cx: &mut Context<Self>) -> AnyElement {
        let mut cards = div().flex().flex_col();
        let only_one = self.model.settings.accounts.len() == 1;
        for account in &self.model.settings.accounts {
            let uuid = account.uuid.clone();
            let name = account.display_name.clone();
            let skin = div()
                .w(px(SKIN_W))
                .h(px(SKIN_H))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .overflow_hidden()
                .child(match self.skins.get(&account.uuid).cloned().flatten() {
                    Some(skin) => gpui::img(skin.figure)
                        .w(px(SKIN_W))
                        .h(px(SKIN_H))
                        .object_fit(gpui::ObjectFit::Contain)
                        .into_any_element(),
                    // Loading or unavailable: a faint silhouette, same size.
                    None => div()
                        .w(px(SKIN_W * 0.75))
                        .h(px(SKIN_H * 0.9))
                        .rounded(px(8.))
                        .bg(theme::white(0.06))
                        .into_any_element(),
                });
            let caption = |text: &'static str| {
                div()
                    .text_size(px(theme::TEXT_CAPTION))
                    .line_height(px(16.))
                    .font_weight(theme::WEIGHT_STRONG)
                    .text_color(theme::text_dim())
                    .child(SharedString::from(text))
            };
            // Before the first refresh the list is not known: show the
            // account's own player as the only row.
            let profiles = if self.model.settings.profiles.is_empty() {
                vec![ProfileInfo {
                    id: account.uuid.clone(),
                    name: account.display_name.clone(),
                    selected: true,
                }]
            } else {
                self.model.settings.profiles.clone()
            };
            let heading = if account.user_login.is_empty() {
                name
            } else {
                account.user_login.clone()
            };
            let text = div()
                .flex()
                .flex_col()
                .flex_1()
                .min_w(px(0.))
                .items_start()
                .justify_center()
                .child(caption(strings::ACCOUNT_LOGIN))
                .child(
                    div()
                        .max_w_full()
                        .mt(px(theme::SP1))
                        .truncate()
                        .text_size(px(theme::TEXT_TITLE))
                        .font_family(theme::font_heading())
                        .line_height(px(28.))
                        .font_weight(theme::WEIGHT_STRONG)
                        .child(SharedString::from(heading)),
                )
                .child(
                    div()
                        .w_full()
                        .mt(px(theme::SP4))
                        .child(caption(strings::PROFILES_LABEL))
                        .child(self.profile_list(&profiles, cx)),
                )
                .child(
                    div().mt(px(theme::SP4)).child(
                        button(
                            SharedString::from(format!("logout-{}", account.uuid)),
                            strings::ACCOUNT_LOGOUT,
                            ButtonKind::Danger,
                            true,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if only_one {
                                this.open_overlay(Overlay::Dialog(DialogSpec {
                                    kind: DialogKind::LogoutLastAccount { uuid: uuid.clone() },
                                    title: strings::js(
                                        "settings.authAccountLogout.lastAccountWarningTitle",
                                    ),
                                    description: strings::js(
                                        "settings.authAccountLogout.lastAccountWarningMessage",
                                    ),
                                    acknowledge: strings::js(
                                        "settings.authAccountLogout.confirmButton",
                                    ),
                                    dismiss: Some(strings::js(
                                        "settings.authAccountLogout.cancelButton",
                                    )),
                                    dim: true,
                                }));
                            } else {
                                this.send(UiAction::Logout(uuid.clone()));
                            }
                            cx.notify();
                        })),
                    ),
                );
            let body = card()
                .flex_row()
                .items_center()
                .gap(px(theme::SP4))
                .p(px(theme::SP4))
                .child(skin)
                .child(text);
            cards = cards.child(self.group(None, body.into_any_element()));
        }
        div()
            .flex()
            .flex_col()
            .child(self.tab_header(strings::ACCOUNT_TAB.to_owned(), None))
            .child(cards)
            .into_any_element()
    }

    // ----- Minecraft -----

    fn tab_minecraft(&self, cx: &mut Context<Self>) -> AnyElement {
        let game = &self.model.settings.game;
        let fullscreen = game.fullscreen;
        let auto_connect = game.auto_connect;
        let resolution = card()
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(theme::SP3))
                    .child(div().flex_1().child(self.width_input.clone()))
                    .child(
                        div()
                            .flex_none()
                            .text_size(px(theme::TEXT_BODY))
                            .text_color(theme::text_faint())
                            .child("\u{00d7}"),
                    )
                    .child(div().flex_1().child(self.height_input.clone())),
            )
            .into_any_element();
        let toggles = self.rows_card(vec![
            self.field_row(
                strings::ejs("settings.launchFullscreenTitle"),
                None,
                crate::ui::widgets::toggle("fullscreen", fullscreen, false)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.model.settings.game.fullscreen ^= true;
                        cx.notify();
                    }))
                    .into_any_element(),
            ),
            self.field_row(
                strings::ejs("settings.autoConnectTitle"),
                None,
                crate::ui::widgets::toggle("auto-connect", auto_connect, false)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.model.settings.game.auto_connect ^= true;
                        cx.notify();
                    }))
                    .into_any_element(),
            ),
        ]);
        div()
            .flex()
            .flex_col()
            .child(self.tab_header(
                strings::ejs("settings.minecraftTabHeaderText"),
                Some(strings::ejs("settings.minecraftTabHeaderDesc")),
            ))
            .child(self.group(
                Some(strings::ejs("settings.gameResolutionTitle")),
                resolution,
            ))
            .child(self.group(Some(strings::MC_LAUNCH_TITLE.to_owned()), toggles))
            .into_any_element()
    }

    // ----- Java -----

    pub(in crate::ui) fn drag_slider(&mut self, x: Pixels, cx: &mut Context<Self>) {
        let Some(which) = self.slider_drag else {
            return;
        };
        let index = if which == RamSlider::Max { 0 } else { 1 };
        let bounds = self.slider_cells[index].get();
        let java = &mut self.model.settings.java;
        let value = value_at(x, bounds, java.range_min, java.range_max, 0.5);
        match which {
            RamSlider::Max => {
                java.max_ram = value;
                if java.min_ram > value {
                    java.min_ram = value;
                }
            }
            RamSlider::Min => {
                java.min_ram = value;
                if java.max_ram < value {
                    java.max_ram = value;
                }
            }
        }
        cx.notify();
    }

    fn ram_row(&self, which: RamSlider, cx: &mut Context<Self>) -> AnyElement {
        let java = &self.model.settings.java;
        let (value, title, id, index) = match which {
            RamSlider::Max => (java.max_ram, strings::ejs("settings.maxRAM"), "max-ram", 0),
            RamSlider::Min => (java.min_ram, strings::ejs("settings.minRAM"), "min-ram", 1),
        };
        let color = bar_color(value, java.total_gb);
        let track = slider(
            id,
            value,
            java.range_min,
            java.range_max,
            color,
            &self.slider_cells[index],
        )
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                this.slider_drag = Some(which);
                this.drag_slider(event.position.x, cx);
            }),
        );
        div()
            .flex()
            .flex_col()
            .gap(px(theme::SP1))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .justify_between()
                    .items_baseline()
                    .child(
                        div()
                            .text_size(px(theme::TEXT_BODY))
                            .font_weight(theme::WEIGHT_STRONG)
                            .child(SharedString::from(title)),
                    )
                    .child(
                        div()
                            .text_size(px(theme::TEXT_BODY))
                            .font_weight(theme::WEIGHT_BOLD)
                            .child(SharedString::from(format!("{value:.1} Гб"))),
                    ),
            )
            .child(track)
            .into_any_element()
    }

    fn file_selector(
        &self,
        id: &'static str,
        icon_kind: Icon,
        value: String,
        button_label: String,
        cx: &mut Context<Self>,
        on_click: impl Fn(&mut Self, &mut Context<Self>) + 'static,
    ) -> AnyElement {
        div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(theme::SP2))
            .w_full()
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .h(px(theme::CONTROL_HEIGHT))
                    .px(px(theme::SP3))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(theme::SP2))
                    .rounded(px(theme::RADIUS_SM))
                    .bg(theme::field())
                    .child(
                        div()
                            .flex_none()
                            .child(icon(icon_kind, 16., 16., theme::text_dim())),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .truncate()
                            .text_size(px(theme::TEXT_BODY))
                            .text_color(theme::text_dim())
                            .child(SharedString::from(value)),
                    ),
            )
            .child(
                button(id, button_label, ButtonKind::Secondary, true)
                    .on_click(cx.listener(move |this, _, _, cx| on_click(this, cx))),
            )
            .into_any_element()
    }

    /// Opens the native dialog and hands the chosen path to `then`.
    fn pick_path(
        &mut self,
        directories: bool,
        prompt: String,
        cx: &mut Context<Self>,
        then: impl FnOnce(&mut Self, PathBuf, &mut Context<Self>) + 'static,
    ) {
        let receiver = cx.prompt_for_paths(PathPromptOptions {
            files: !directories,
            directories,
            multiple: false,
            prompt: Some(prompt.into()),
        });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(paths))) = receiver.await
                && let Some(path) = paths.into_iter().next()
            {
                this.update(cx, |this, cx| then(this, path, cx)).ok();
            }
        })
        .detach();
    }

    fn tab_java(&self, cx: &mut Context<Self>) -> AnyElement {
        let java = &self.model.settings.java;
        let major = java.major.to_string();
        let (exec_details, exec_color) = match &java.exec_info {
            JavaExecInfo::None => (String::new(), theme::text_dim()),
            JavaExecInfo::Valid { version, vendor } => (
                strings::js_with(
                    "settings.java.selectedJava",
                    &[("version", version), ("vendor", vendor)],
                ),
                theme::accent_text(),
            ),
            JavaExecInfo::Invalid => (
                strings::js("settings.java.invalidSelection"),
                theme::danger(),
            ),
        };
        let path_desc = format!(
            "<strong>{}</strong><br>{}",
            strings::js_with("settings.java.requiresJava", &[("major", &major)]),
            strings::ejs_with(
                "settings.javaPathDesc",
                &[("pathSuffix", &java.path_suffix)]
            ),
        );
        let options_link = strings::js_with("settings.java.availableOptions", &[("major", &major)]);
        let options_url = java.options_url.clone();

        let jvm_desc = richtext::parse(&strings::ejs("settings.jvmOptsDesc"));
        let exec_desc = richtext::parse(&path_desc);

        let memory = card()
            .gap(px(theme::SP4))
            .child(self.ram_row(RamSlider::Max, cx))
            .child(self.ram_row(RamSlider::Min, cx))
            .child(
                self.hint(div())
                    .child(SharedString::from(strings::ejs("settings.memoryDesc"))),
            )
            .into_any_element();

        let executable = card()
            .gap(px(theme::SP3))
            .when(!exec_details.is_empty(), |d| {
                d.child(
                    div()
                        .truncate()
                        .text_size(px(theme::TEXT_CAPTION))
                        .font_weight(theme::WEIGHT_STRONG)
                        .text_color(exec_color)
                        .child(SharedString::from(exec_details)),
                )
            })
            .child(self.file_selector(
                "java-exec-select",
                Icon::Java,
                java.executable.clone(),
                strings::ejs("settings.javaExecSelButtonText"),
                cx,
                |this, cx| {
                    let prompt = strings::ejs("settings.javaExecSelDialogTitle");
                    this.pick_path(false, prompt, cx, |this, path, cx| {
                        this.model.settings.java.executable = path.display().to_string();
                        this.send(UiAction::ValidateJava(path));
                        cx.notify();
                    });
                },
            ))
            .child(
                self.hint(div())
                    .child(richtext::render("java-exec-desc", &exec_desc)),
            )
            .into_any_element();

        let jvm = card()
            .gap(px(theme::SP3))
            .child(div().w_full().child(self.jvm_input.clone()))
            .child(
                self.hint(div())
                    .child(richtext::render("jvm-desc", &jvm_desc))
                    .child(
                        div().mt(px(theme::SP2)).flex().child(
                            link_button("jvm-options-link", SharedString::from(options_link))
                                .text_color(theme::accent_text())
                                .on_click(move |_, _, cx| cx.open_url(&options_url)),
                        ),
                    ),
            )
            .into_any_element();

        div()
            .flex()
            .flex_col()
            .child(self.tab_header(
                strings::ejs("settings.tabJavaHeaderText"),
                Some(strings::ejs("settings.tabJavaHeaderDesc")),
            ))
            .child(self.selected_server_card(cx))
            .child(self.group(Some(strings::ejs("settings.memoryTitle")), memory))
            .child(self.group(
                Some(strings::ejs("settings.javaExecutableTitle")),
                executable,
            ))
            .child(self.group(Some(strings::ejs("settings.jvmOptsTitle")), jvm))
            .into_any_element()
    }

    // ----- Launcher -----

    fn tab_launcher(&self, cx: &mut Context<Self>) -> AnyElement {
        let launcher = &self.model.settings.launcher;
        let (check_color, release_title) = if launcher.prerelease {
            (
                theme::warning(),
                strings::js("settings.about.preReleaseTitle"),
            )
        } else {
            (
                theme::accent_text(),
                strings::js("settings.about.stableReleaseTitle"),
            )
        };
        let version_line = format!(
            "{}{}",
            strings::ejs("settings.versionText"),
            launcher.app_version
        );
        let data_dir_desc = richtext::parse(&strings::ejs("settings.dataDirectoryDesc"));

        let about = card()
            .gap(px(theme::SP4))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(theme::SP3))
                    .child(div().flex_none().child(self.logo_img(48.)))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_w(px(0.))
                            .gap(px(2.))
                            .child(
                                div()
                                    .truncate()
                                    .text_size(px(theme::TEXT_LEAD))
                                    .font_weight(theme::WEIGHT_BOLD)
                                    .child(SharedString::from(strings::ejs_with(
                                        "settings.aboutTitle",
                                        &[("appName", &strings::ejs("app.title"))],
                                    ))),
                            )
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap(px(theme::SP2))
                                    .child(
                                        div()
                                            .w(px(8.))
                                            .h(px(8.))
                                            .flex_none()
                                            .rounded(px(theme::RADIUS_PILL))
                                            .bg(check_color),
                                    )
                                    .child(
                                        div()
                                            .truncate()
                                            .text_size(px(theme::TEXT_CAPTION))
                                            .font_weight(theme::WEIGHT_STRONG)
                                            .text_color(check_color)
                                            .child(SharedString::from(release_title)),
                                    ),
                            )
                            // Own line: a dev version (1.0.0-dev.12.gabc1234) is long.
                            .child(
                                div()
                                    .truncate()
                                    .text_size(px(theme::TEXT_CAPTION))
                                    .text_color(theme::text_dim())
                                    .child(SharedString::from(version_line)),
                            ),
                    ),
            )
            .child(
                button_with_icon(
                    "open-logs",
                    Icon::Folder,
                    strings::MR_OPEN_LOGS,
                    ButtonKind::Secondary,
                    true,
                )
                .w_full()
                .on_click(cx.listener(|this, _, _, _| this.send(UiAction::OpenLogFolder))),
            )
            .into_any_element();

        let data_dir = card()
            .gap(px(theme::SP3))
            .child(self.file_selector(
                "data-dir-select",
                Icon::Folder,
                launcher.data_dir.clone(),
                strings::ejs("settings.chooseFolder"),
                cx,
                |this, cx| {
                    let prompt = strings::ejs("settings.selectDataDirectory");
                    this.pick_path(true, prompt, cx, |this, path, cx| {
                        this.model.settings.launcher.data_dir = path.display().to_string();
                        cx.notify();
                    });
                },
            ))
            .child(
                self.hint(div())
                    .child(richtext::render("data-dir-desc", &data_dir_desc)),
            )
            .into_any_element();

        div()
            .flex()
            .flex_col()
            .child(self.tab_header(
                strings::ejs("settings.launcherTabHeaderText"),
                Some(strings::ejs("settings.launcherTabHeaderDesc")),
            ))
            .child(self.group(None, about))
            .child(self.group(Some(strings::ejs("settings.dataDirectoryTitle")), data_dir))
            .into_any_element()
    }
}
