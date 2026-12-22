use super::input::{input_content, input_group};
use nsh_base::{SliderValue, dialog, slider};
use nsh_core::prelude::*;
use std::time::{Duration, Instant};

use super::{GREY, section_title};
use crate::{
    i18n::{message, t, tr},
    persistence::Library,
    store::{TimerRules, TimerState},
};

const DISCARD_DELAY: Duration = Duration::from_secs(5);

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
    pending: Signal<Option<RuleChange>>,
}

impl RuleEditor {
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
            } else if save || Instant::now() >= change.discard_after {
                if let Err(message) = self.apply(&change, save) {
                    error.set(message);
                }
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
                dialog()
                    .animation(nsh_core::ModalAnimation::None)
                    .on_cancel(move || self.pending.set(None))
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
                                    .text_color(rgb(GREY))
                                    .child(text(tr("change_timer_rules")).text_size(px(18.0)))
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
                                        .text_size(px(13.0)),
                                    )
                                    .child(when(
                                        move || !error.get().is_empty(),
                                        move || {
                                            text(move || error.get())
                                                .text_size(px(12.0))
                                                .text_color(rgb(0xb34230))
                                        },
                                    ))
                                    .child(super::profiles::text_button(
                                        "keep_timer_progress",
                                        move || self.pending.set(None),
                                    ))
                                    .child(
                                        super::profiles::text_button(
                                            "save_time_and_change_rules",
                                            move || self.confirm(true, error),
                                        )
                                        .disabled(move || {
                                            self.timer.get().tracked_focus_seconds() == 0
                                        })
                                        .disabled_style(|s| s.opacity(0.5)),
                                    )
                                    .child(
                                        super::profiles::colored_text_button(
                                            "discard_progress_and_change_rules".into(),
                                            0xb34230,
                                            move || self.confirm(false, error),
                                        )
                                        .disabled(move || !ready.get())
                                        .disabled_style(|s| s.opacity(0.5)),
                                    )
                                    .child(view().min_h(px(32.0)).child(when(
                                        move || !ready.get(),
                                        || {
                                            text(tr("rule_change_discard_delay"))
                                                .text_size(px(12.0))
                                        },
                                    ))),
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
}

pub(crate) fn config_tab(
    timer: Signal<TimerState>,
    library: Signal<Library>,
    active: Signal<i64>,
) -> View {
    let pending = signal(None::<RuleChange>);
    let editor = RuleEditor {
        timer,
        library,
        active,
        pending,
    };
    effect(move || {
        let id = active.get();
        if pending
            .get_untracked()
            .is_some_and(|change| change.profile_id != id)
        {
            pending.set(None);
        }
    });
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
                .mb(px(18.0))
                .child(section_title("rules"))
                .child(
                    view()
                        .role(AccessibilityRole::Button)
                        .label(crate::i18n::tr("restore_default"))
                        .on_press(move || editor.request(TimerRules::default()))
                        .child(
                            text(crate::i18n::tr("restore_default"))
                                .text_size(px(13.0))
                                .text_color(rgb(GREY)),
                        ),
                ),
        )
        .child(rule_slider(editor, Rule::Focus, "stay_focused_rule", 120.0))
        .child(rule_slider(editor, Rule::ShortBreak, "short_break", 60.0))
        .child(rule_slider(editor, Rule::LongBreak, "long_break", 60.0))
        .child(rule_slider(editor, Rule::Rounds, "session_rounds", 10.0))
        .child(section_title("special_breaks").mt(px(9.0)).mb(px(14.0)))
        .child(
            view()
                .gap(px(12.0))
                .child(special_row(timer, 0))
                .child(special_row(timer, 2)),
        )
        .child(view().h(px(24.0)).flex_shrink_0())
        .child(editor.confirmation())
}

fn rule_slider(editor: RuleEditor, rule: Rule, label: &'static str, max: f64) -> View {
    let timer = editor.timer;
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
                        let value = rule.value(&timer.get().rules);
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
                .value(move || SliderValue::Single(f64::from(rule.value(&timer.get().rules))))
                .accessibility_label(crate::i18n::optional(label))
                .track_class("h-6 justify-center")
                .indicator_class("h-1.5 rounded-full bg-[#e5e5e5]")
                .range_class("h-full rounded-full bg-[#0083c9]")
                .thumb_class("w-[19px] h-3 rounded-full border border-[#0083c9] bg-white")
                .on_change_end(move |value: &SliderValue| {
                    let mut rules = timer.get().rules.clone();
                    let value = value.start().round() as u32;
                    match rule {
                        Rule::Focus => rules.focus_minutes = value,
                        Rule::ShortBreak => rules.short_break_minutes = value,
                        Rule::LongBreak => rules.long_break_minutes = value,
                        Rule::Rounds => rules.rounds = value,
                    }
                    editor.request(rules);
                }),
        )
}

fn special_row(timer: Signal<TimerState>, start: usize) -> View {
    view()
        .flex_row()
        .gap(px(12.0))
        .child(special_break(timer, start))
        .child(special_break(timer, start + 1))
}

fn special_break(timer: Signal<TimerState>, index: usize) -> View {
    let invalid = move || {
        let entry = &timer.get().rules.special_breaks[index];
        (!entry.time.is_empty() || !entry.minutes.is_empty()) && entry.schedule().is_none()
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
                .value(move || timer.get().rules.special_breaks[index].time.clone())
                .on_change(move |value: &str| {
                    timer.update(|state| {
                        state.rules.special_breaks[index].time = value.to_owned();
                    })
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
                .value(move || timer.get().rules.special_breaks[index].minutes.clone())
                .on_change(move |value: &str| {
                    timer.update(|state| {
                        state.rules.special_breaks[index].minutes = value.to_owned();
                    })
                }),
        )
}
