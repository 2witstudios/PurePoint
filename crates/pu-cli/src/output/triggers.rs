use owo_colors::OwoColorize;
use pu_core::protocol::{AgentTriggers, TriggerPreset};
use pu_core::types::{MessageDraft, PullRequestState, TriggerAction, TriggerDraft, TriggerRepeat};

fn repeat(repeat: TriggerRepeat) -> &'static str {
    match repeat {
        TriggerRepeat::Once => "once",
        TriggerRepeat::Every => "every time",
        TriggerRepeat::UntilPasses => "until it passes",
        TriggerRepeat::UntilDone => "until it's done",
    }
}

/// The start of a message or command, on one line.
fn short(text: &str) -> String {
    const MOST: usize = 60;
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    match line.char_indices().nth(MOST) {
        Some((end, _)) => format!("{}…", &line[..end]),
        None => line,
    }
}

/// The chat's pull request, and the offer to follow it.
fn pull_request_lines(list: &AgentTriggers) -> Vec<String> {
    let Some(pr) = &list.pull_request else {
        return Vec::new();
    };
    let state = match pr.state {
        PullRequestState::Open => "open",
        PullRequestState::Merged => "merged",
        PullRequestState::Closed => "closed",
    };
    let mut lines = vec![format!(
        "PR #{} {} ({state}) {}",
        pr.number,
        short(&pr.title),
        pr.url
    )];
    if list.offer_pr_events {
        lines.push(format!(
            "  Subscribe to PR events: pu trigger subscribe {0} (or pu trigger dismiss {0})",
            list.agent_id
        ));
    }
    lines
}

pub(crate) fn print_list(list: &AgentTriggers) {
    for line in pull_request_lines(list) {
        println!("{line}");
    }
    if list.triggers.is_empty() {
        println!("No triggers");
        return;
    }
    let now = chrono::Utc::now().timestamp_millis();
    for trigger in &list.triggers {
        let state = match (trigger.enabled, trigger.paused.is_some()) {
            (_, true) => "paused".yellow().to_string(),
            (true, false) => "on".green().to_string(),
            (false, false) => "off".dimmed().to_string(),
        };
        println!(
            "{} {} ({}) {state}",
            trigger.id.dimmed(),
            trigger.spec.event.title().bold(),
            repeat(trigger.spec.repeat),
        );
        match &trigger.spec.action {
            TriggerAction::Send { message } => println!("  send {}", short(&message.text)),
            TriggerAction::Run { command, .. } => println!("  run {}", short(command)),
        }
        if let Some(status) = trigger.status(now) {
            println!("  {status}");
        }
    }
}

pub(crate) fn print_presets(presets: &[TriggerPreset]) {
    if presets.is_empty() {
        println!("No trigger presets");
        return;
    }
    for preset in presets {
        let about = match &preset.error {
            Some(error) => format!("{} {error}", "can't be used:".red()),
            None => preset.description.clone(),
        };
        println!(
            "{:<20} {:<8} {}",
            preset.name,
            preset.scope.dimmed(),
            short(&about)
        );
    }
}

fn print_draft(draft: &TriggerDraft) {
    println!(
        "  {} ({})",
        draft.event.title().bold(),
        repeat(draft.repeat)
    );
    let message = |message: &MessageDraft| match message {
        MessageDraft::Text { text, .. } => short(text),
        MessageDraft::Prompt { prompt, .. } => format!("the prompt '{prompt}'"),
    };
    match &draft.action {
        TriggerAction::Send { message: draft } => println!("    send {}", message(draft)),
        TriggerAction::Run {
            command, on_fail, ..
        } => {
            // In full: it is what adding the preset lets run.
            println!("    run {command}");
            if let Some(draft) = on_fail {
                println!("    if it fails, send {} and the output", message(draft));
            }
        }
    }
}

pub(crate) fn print_preset(preset: &TriggerPreset) {
    println!("{} ({})", preset.name.bold(), preset.scope.dimmed());
    if !preset.description.is_empty() {
        println!("  {}", preset.description);
    }
    if let Some(error) = &preset.error {
        println!("  {} {error}", "can't be used:".red());
    }
    preset.triggers.iter().for_each(print_draft);
}

#[cfg(test)]
mod tests {
    use super::*;
    use pu_core::types::PullRequestLink;

    fn list(state: PullRequestState, offer: bool) -> AgentTriggers {
        AgentTriggers {
            agent_id: "ag-1".into(),
            revision: 1,
            pull_request: Some(PullRequestLink {
                number: 702,
                url: "https://github.com/o/r/pull/702".into(),
                title: "Fix the pane".into(),
                state,
            }),
            offer_pr_events: offer,
            triggers: Vec::new(),
        }
    }

    #[test]
    fn given_a_pull_request_should_head_the_list_and_offer_to_subscribe() {
        assert_eq!(
            pull_request_lines(&list(PullRequestState::Open, true)),
            [
                "PR #702 Fix the pane (open) https://github.com/o/r/pull/702",
                "  Subscribe to PR events: pu trigger subscribe ag-1 (or pu trigger dismiss ag-1)",
            ]
        );
        assert_eq!(
            pull_request_lines(&list(PullRequestState::Merged, false)),
            ["PR #702 Fix the pane (merged) https://github.com/o/r/pull/702"]
        );
        let mut none = list(PullRequestState::Open, false);
        none.pull_request = None;
        assert!(pull_request_lines(&none).is_empty());
    }
}
