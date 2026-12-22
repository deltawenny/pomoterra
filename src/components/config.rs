use super::input::{input_content, input_group};
use nsh_base::{SliderValue, dialog, slider};
use nsh_core::{
    element::reactive::{LinkedSignal, linked_signal},
    prelude::*,
};
use std::time::{Duration, Instant};

use super::{BLUE, GREY, section_title};
use crate::{
    i18n::{message, t, tr},
    icons::Icon,
    persistence::Library,
    store::{TimerRules, TimerState},
};

const DISCARD_DELAY: Duration = Duration::from_secs(5);
const DANGER: u32 = 0xb34230;

#[derive(Clone, PartialEq)]
struct RuleChange {
    profile_id: i64,
    rules: TimerRules,
    discard_after: Instant,
}

#[derive(Clone, Copy)]
struct RuleEditor {
    timer: Signal<TimerState>,
    library: Signal<Library>,
    active: Signal<i64>,
    applied: Memo<(i64, TimerRules)>,
    draft: LinkedSignal<TimerRules>,
    pending: LinkedSignal<Option<RuleChange>>,
}

impl RuleEditor {
    fn has_edits(self) -> bool {
        self.draft.get() != self.applied.with(|(_, rules)| rules.clone())
    }

    fn rules_action(self) {
        self.request(if self.has_edits() {
            self.draft.get()
        } else {
            TimerRules::default()
        });
    }
    fn request(self, rules: TimerRules) {
        let state = self.timer.get();
        if self.pending.get().is_some() || state.rules == rules {
            return;
        }
        let change = RuleChange {
            profile_id: self.active.get(),
            rules,
            discard_after: Instant::now() + DISCARD_DELAY,
        };
        if state.has_progress() {
            self.pending.set(Some(change));
        } else if let Err(error) = self.apply(&change, false) {
            self.library.update(|data| data.error = error);
        }
    }

    fn apply(self, change: &RuleChange, save: bool) -> Result<(), String> {
        let mut next = self.timer.get();
        // Account for the elapsed time since the last UI tick. A focus that
        // finished while the dialog was open is kept even when discarding.
        next.tick(Instant::now());
        if save {
            next.commit_partial_focus();
        }
        next.configure(|rules| *rules = change.rules.clone());

        let data = self.library.get();
        let profile = data.profiles.iter().find(|p| p.id == change.profile_id);
        let (Some(db), Some(profile)) = (data.database.as_ref(), profile) else {
            return Err(t("storage_unavailable"));
        };
        db.apply_timer_rules(profile, &next)?;
        let sessions = (!next.completed.is_empty()).then(|| db.sessions());
        next.completed.clear();
        batch(move || {
            self.library.update(|data| {
                if let Some(profile) = data.profiles.iter_mut().find(|p| p.id == change.profile_id)
                {
                    profile.rules = next.rules.clone();
                }
                data.error.clear();
                match sessions {
                    Some(Ok(sessions)) => data.sessions = sessions,
                    Some(Err(error)) => data.error = error,
                    None => {}
                }
            });
            self.timer.set(next);
            self.pending.set(None);
        });
        Ok(())
    }

    fn confirm(self, save: bool, error: Signal<String>) {
        if let Some(change) = self.pending.get() {
            if change.profile_id != self.active.get() {
                self.pending.set(None);
            } else if (save || Instant::now() >= change.discard_after)
                && let Err(message) = self.apply(&change, save)
            {
                error.set(message);
            }
        }
    }

    fn confirmation(self) -> impl IntoElement {
        when(
            move || self.pending.get().is_some(),
            move || {
                let ready = signal(false);
                let error = signal(String::new());
                if let Some(change) = self.pending.get_untracked() {
                    set_timeout(
                        change
                            .discard_after
                            .saturating_duration_since(Instant::now()),
                        move || ready.set(true),
                    );
                }
                let close = move || self.pending.set(None);
                dialog()
                    .animation(nsh_core::ModalAnimation::None)
                    .on_cancel(close)
                    .child(
                        view()
                            .flex_1()
                            .items_center()
                            .justify_center()
                            .px(px(16.0))
                            .bg(rgba(0x00000066))
                            .child(
                                view()
                                    .w_full()
                                    .max_w(px(420.0))
                                    .p(px(20.0))
                                    .gap(px(12.0))
                                    .rounded(px(8.0))
                                    .bg(rgb(0xffffff))
                                    .app_class("shadow-lg")
                                    .text_color(rgb(GREY))
                                    .child(
                                        view()
                                            .flex_row()
                                            .gap(px(8.0))
                                            .items_center()
                                            .child(
                                                text(tr("change_timer_rules"))
                                                    .flex_1()
                                                    .min_w(px(0.0))
                                                    .text_size(px(18.0))
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .text_color(rgb(0x222222)),
                                            )
                                            .child(super::profiles::action(
                                                "keep_timer_progress",
                                                Icon::X,
                                                close,
                                            )),
                                    )
                                    .child(text(tr("rule_change_warning")).text_size(px(13.0)))
                                    .child(
                                        text(move || {
                                            let seconds = self.timer.get().tracked_focus_seconds();
                                            message(
                                                "rule_change_tracked",
                                                &[(
                                                    "time",
                                                    format!("{}:{:02}", seconds / 60, seconds % 60),
                                                )],
                                            )
                                        })
                                        .text_size(px(13.0))
                                        .p(px(10.0))
                                        .rounded(px(5.0))
                                        .bg(rgb(0xf0f6fa)),
                                    )
                                    .child(when(
                                        move || !error.get().is_empty(),
                                        move || {
                                            text(move || error.get())
                                                .text_size(px(12.0))
                                                .text_color(rgb(DANGER))
                                        },
                                    ))
                                    .child(
                                        view()
                                            .mt(px(8.0))
                                            .pt(px(12.0))
                                            .border_t_1()
                                            .border_color(rgb(0xe5e5e5))
                                            .gap(px(8.0))
                                            .child(
                                                text(tr("rule_change_discard_delay"))
                                                    .text_size(px(12.0))
                                                    .opacity(move || {
                                                        if ready.get() { 0.0_f32 } else { 1.0 }
                                                    })
                                                    .accessibility_elements_hidden(move || {
                                                        ready.get()
                                                    }),
                                            )
                                            .child(
                                                rule_button(
                                                    tr("save_time_and_change_rules"),
                                                    Some(Icon::Save),
                                                    RuleButtonStyle::Primary,
                                                    move || self.confirm(true, error),
                                                )
                                                .disabled(move || {
                                                    self.timer.get().tracked_focus_seconds() == 0
                                                })
                                                .disabled_style(|s| s.opacity(0.5)),
                                            )
                                            .child(
                                                rule_button(
                                                    tr("discard_progress_and_change_rules"),
                                                    Some(Icon::Trash2),
                                                    RuleButtonStyle::Danger(ready),
                                                    move || self.confirm(false, error),
                                                )
                                                .disabled(move || !ready.get())
                                                .disabled_style(|s| s.opacity(0.5)),
                                            ),
                                    ),
                            ),
                    )
            },
        )
    }
}

#[derive(Clone, Copy)]
enum Rule {
    Focus,
    ShortBreak,
    LongBreak,
    Rounds,
}

impl Rule {
    fn value(self, rules: &TimerRules) -> u32 {
        match self {
            Self::Focus => rules.focus_minutes,
            Self::ShortBreak => rules.short_break_minutes,
            Self::LongBreak => rules.long_break_minutes,
            Self::Rounds => rules.rounds,
        }
    }

    fn set(self, rules: &mut TimerRules, value: u32) {
        match self {
            Self::Focus => rules.focus_minutes = value,
            Self::ShortBreak => rules.short_break_minutes = value,
            Self::LongBreak => rules.long_break_minutes = value,
            Self::Rounds => rules.rounds = value,
        }
    }
}

enum RuleButtonStyle {
    Primary,
    Text,
    Danger(Signal<bool>),
}

fn rule_button(
    label: impl Fn() -> String + Clone + 'static,
    glyph: Option<Icon>,
    style: RuleButtonStyle,
    run: impl Fn() + 'static,
) -> View {
    let hovered = signal(false);
    let text_only = matches!(style, RuleButtonStyle::Text);
    let header_action = glyph.is_none();
    let (color, background, focus, invert_when_ready) = match style {
        RuleButtonStyle::Primary => (0xffffff, BLUE, 0x006ba5, None),
        RuleButtonStyle::Text => (GREY, 0xffffff, 0xeaf4fa, None),
        RuleButtonStyle::Danger(ready) => (DANGER, 0xffffff, 0xfff3ee, Some(ready)),
    };
    let inverted = move || hovered.get() && invert_when_ready.is_some_and(|ready| ready.get());
    let foreground = move || if inverted() { 0xffffff } else { color };
    view()
        .role(AccessibilityRole::Button)
        .label(label.clone())
        .on_press(run)
        .flex_row()
        .items_center()
        .justify_center()
        .gap(px(8.0))
        .px(px(10.0))
        .py(px(6.0))
        .when(header_action, |button| button.h(px(32.0)))
        .when(!header_action, |button| button.min_h(px(34.0)))
        .rounded(px(5.0))
        // Reserve the same border space for both header actions.
        .border_1()
        .border_color(if text_only {
            rgba(0x00000000)
        } else {
            rgb(if background == 0xffffff { color } else { background })
        })
        .when(!text_only, |button| button.bg(rgb(background)))
        .when(invert_when_ready.is_some(), |button| {
            button
                .on_mouse_enter(move |_: &MouseEvent| hovered.set(true))
                .on_mouse_leave(move |_: &MouseEvent| hovered.set(false))
        })
        .when(text_only, |button| button.hover(|s| s.bg(rgb(focus))))
        .when(!text_only && invert_when_ready.is_none(), |button| {
            button.hover(|s| s.bg(rgb(focus)))
        })
        .focus_visible(|s| s.bg(rgb(focus)))
        .style_when(inverted, |s| s.bg(rgb(DANGER)).border_color(rgb(DANGER)))
        .when_some(glyph, |button, glyph| button.child(dynamic(move || {
            // Draw in a centered square without the icon font's baseline offset.
            let path = match glyph {
                Icon::Trash2 => "M3 6h18 M8 6V3h8v3 M5 6l1 15h12l1-15 M10 10v7 M14 10v7",
                Icon::Save => "M5 3h12l4 4v12a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2Z M7 3v6h10V3 M7 21v-8h10v8",
                _ => unreachable!("unsupported rule button icon"),
            };
            let color = foreground();
            nsh_core::element::svg(nsh_core::element::ImageSrc::svg_markup(&format!(
                r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><path d="{path}" fill="none" stroke="#{color:06x}" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"/></svg>"##,
            )))
            .w(px(16.0))
            .h(px(16.0))
            .flex_shrink_0()
            .accessibility_elements_hidden(true)
        })))
        .child(
            text(label)
                .flex_shrink(1.0)
                .min_w(px(0.0))
                .app_class("text-center")
                .text_size(px(13.0))
                .text_color(move || rgb(foreground())),
        )
}

pub(crate) fn config_tab(
    timer: Signal<TimerState>,
    library: Signal<Library>,
    active: Signal<i64>,
) -> View {
    let applied = computed(move || (active.get(), timer.with(|state| state.rules.clone())));
    // Comparing only the applied rules and profile keeps timer ticks from
    // resetting edits. Switching profiles or applying rules starts a new draft.
    let draft = linked_signal(move || applied.with(|(_, rules)| rules.clone()));
    let pending = linked_signal(move || {
        active.get();
        None::<RuleChange>
    });
    let editor = RuleEditor {
        timer,
        library,
        active,
        applied,
        draft,
        pending,
    };
    view()
        .flex_1()
        .px(px(20.0))
        .pt(px(23.0))
        .pb(px(24.0))
        .child(super::profiles::profile_settings(timer, library, active))
        .child(
            view()
                .flex_row()
                .items_center()
                .justify_between()
                .gap(px(8.0))
                .mb(px(18.0))
                .child(section_title("rules"))
                .child(when(
                    move || editor.has_edits(),
                    move || {
                        rule_button(
                            tr("apply_settings"),
                            None,
                            RuleButtonStyle::Primary,
                            move || editor.rules_action(),
                        )
                    },
                ))
                .child(when(
                    move || !editor.has_edits(),
                    move || {
                        rule_button(
                            tr("restore_default"),
                            None,
                            RuleButtonStyle::Text,
                            move || editor.rules_action(),
                        )
                        .disabled(move || draft.get() == TimerRules::default())
                        .disabled_style(|s| s.opacity(0.5))
                    },
                )),
        )
        .child(rule_slider(editor, Rule::Focus, "stay_focused_rule", 120.0))
        .child(rule_slider(editor, Rule::ShortBreak, "short_break", 60.0))
        .child(rule_slider(editor, Rule::LongBreak, "long_break", 60.0))
        .child(rule_slider(editor, Rule::Rounds, "session_rounds", 10.0))
        .child(section_title("special_breaks").mt(px(9.0)).mb(px(14.0)))
        .child(
            view()
                .gap(px(12.0))
                .child(special_row(draft, 0))
                .child(special_row(draft, 2)),
        )
        .child(view().h(px(24.0)).flex_shrink_0())
        .child(editor.confirmation())
}

fn rule_slider(editor: RuleEditor, rule: Rule, label: &'static str, max: f64) -> View {
    let draft = editor.draft;
    view()
        .h(px(54.0))
        .flex_shrink_0()
        .child(
            view()
                .flex_row()
                .justify_between()
                .child(text(crate::i18n::tr(label)).text_size(px(13.0)))
                .child(
                    text(move || {
                        let value = draft.with(|rules| rule.value(rules));
                        format!(
                            "{value} {}",
                            if matches!(rule, Rule::Rounds) {
                                crate::i18n::t("rounds")
                            } else {
                                crate::i18n::t("mins")
                            }
                        )
                    })
                    .text_size(px(13.0)),
                ),
        )
        .child(
            slider()
                .min(1.0)
                .max(max)
                .step(1.0)
                .value(move || {
                    SliderValue::Single(f64::from(draft.with(|rules| rule.value(rules))))
                })
                .accessibility_label(crate::i18n::optional(label))
                .track_class("h-6 justify-center")
                .indicator_class("h-1.5 rounded-full bg-[#e5e5e5]")
                .range_class("h-full rounded-full bg-[#0083c9]")
                .thumb_class("w-[19px] h-3 rounded-full border border-[#0083c9] bg-white")
                .on_change(move |value: &SliderValue| {
                    draft.update(|rules| rule.set(rules, value.start().round() as u32));
                }),
        )
}

fn special_row(draft: LinkedSignal<TimerRules>, start: usize) -> View {
    view()
        .flex_row()
        .gap(px(12.0))
        .child(special_break(draft, start))
        .child(special_break(draft, start + 1))
}

fn special_break(draft: LinkedSignal<TimerRules>, index: usize) -> View {
    let invalid = move || {
        draft.with(|rules| {
            let entry = &rules.special_breaks[index];
            (!entry.time.is_empty() || !entry.minutes.is_empty()) && entry.schedule().is_none()
        })
    };
    input_group(invalid)
        .flex_1()
        .child(
            input_content()
                .flex_1()
                .h_full()
                .label(move || {
                    crate::i18n::message(
                        "special_break_start",
                        &[("number", (index + 1).to_string())],
                    )
                })
                .placeholder(crate::i18n::tr("--:--"))
                .value(move || draft.with(|rules| rules.special_breaks[index].time.clone()))
                .on_change(move |value: &str| {
                    draft.update(|rules| rules.special_breaks[index].time = value.to_owned());
                }),
        )
        .child(
            input_content()
                .w(px(54.0))
                .h_full()
                .border_l_1()
                .border_color(rgb(0xcccccc))
                .label(move || {
                    crate::i18n::message(
                        "special_break_duration",
                        &[("number", (index + 1).to_string())],
                    )
                })
                .placeholder(crate::i18n::tr("min"))
                .value(move || draft.with(|rules| rules.special_breaks[index].minutes.clone()))
                .on_change(move |value: &str| {
                    draft.update(|rules| rules.special_breaks[index].minutes = value.to_owned());
                }),
        )
}
