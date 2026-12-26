use crate::cli::AgentKindArg;
use crate::state::{AgentKind, AgentStatus, Pid, StatusFile};
use crate::tmux::{PaneId, TmuxPaneContext};
use anyhow::{Context, Result};
use etcetera::BaseStrategy;
use serde::Deserialize;
use std::collections::HashMap;
use std::fs::OpenOptions;
use std::io::{Read, Write};
use std::path::Path;
use tmux_interface::{RefreshClient, Tmux};
use tracing::error_span;

type ExtraFields = HashMap<String, serde_json::Value>;

/// Agent Plugins 1.1.0 portable hooks plus Claude Code extension events.
/// - https://agent-plugins.org/schemas/1.1.0/hooks.schema.json
/// - https://code.claude.com/docs/en/hooks
#[derive(Deserialize, Debug)]
#[serde(tag = "hook_event_name")]
enum HookInput {
    // Agent Plugins 1.1.0 core events
    SessionStart(#[expect(dead_code)] ExtraFields),
    UserPromptSubmit(#[expect(dead_code)] ExtraFields),
    PreToolUse {
        tool_name: Option<String>,
        #[expect(dead_code)]
        #[serde(flatten)]
        extra_fields: ExtraFields,
    },
    PostToolUse(#[expect(dead_code)] ExtraFields),
    Stop(#[expect(dead_code)] ExtraFields),

    // Claude Code extension events
    PostToolUseFailure(#[expect(dead_code)] ExtraFields),
    Notification {
        notification_type: NotificationType,
        #[expect(dead_code)]
        #[serde(flatten)]
        extra_fields: ExtraFields,
    },
    PermissionRequest(#[expect(dead_code)] ExtraFields),

    // Forward compatibility for unknown future events
    #[serde(other)]
    Unknown,
}

/// https://code.claude.com/docs/en/hooks#notification
#[derive(Deserialize, Debug)]
#[serde(rename_all = "snake_case")]
enum NotificationType {
    IdlePrompt,
    PermissionRequest,
    ElicitationDialog,
    #[serde(untagged)]
    Unknown(String),
}

fn is_question_tool(name: &str) -> bool {
    matches!(name, "AskUserQuestion" | "ask_question")
}

pub fn run(base_dirs: &dyn BaseStrategy, stdin: impl Read, agent: AgentKindArg) {
    let ctx = match TmuxPaneContext::current() {
        Ok(ctx) => ctx,
        Err(err) => {
            tracing::warn!("Failed to load tmux pane context: {err}");
            return;
        }
    };

    // Use parent PID (the agent's PID) rather than our own
    let parent_pid = std::os::unix::process::parent_id();
    let kind = match agent {
        AgentKindArg::Claude => AgentKind::Claude,
        AgentKindArg::Agy => AgentKind::Agy,
    };

    let span = error_span!("hook", %ctx, parent_pid, ?kind);
    let _span = span.enter();

    // Per Agent Plugins 1.1.0, empty stdout expresses "no opinion" and allows
    // the loop to proceed; errors go to stderr and amux.log only.
    match handle_inner(base_dirs, stdin, ctx.pane_id, parent_pid, kind) {
        Ok(Some(AgentStatus::Waiting)) => ring_bell(ctx.pane_tty.as_deref()),
        Ok(_) => {}
        Err(err) => tracing::error!("{err:#}"),
    }
}

fn handle_inner(
    base_dirs: &dyn BaseStrategy,
    mut stdin: impl Read,
    pane_id: PaneId,
    parent_pid: Pid,
    kind: AgentKind,
) -> Result<Option<AgentStatus>> {
    let mut json = String::new();
    stdin
        .read_to_string(&mut json)
        .context("failed to read stdin")?;
    tracing::trace!("Parsing stdin: {json}");

    let event = serde_json::from_str::<HookInput>(&json)
        .with_context(|| format!("failed to parse hook input: {json}"))?;

    let status = match &event {
        HookInput::UserPromptSubmit(..)
        | HookInput::PostToolUse(..)
        | HookInput::PostToolUseFailure(..) => AgentStatus::Working,
        HookInput::PreToolUse { tool_name, .. } => {
            if tool_name.as_deref().is_some_and(is_question_tool) {
                AgentStatus::Waiting
            } else {
                AgentStatus::Working
            }
        }
        HookInput::PermissionRequest(..) => AgentStatus::Waiting,
        HookInput::Notification {
            notification_type, ..
        } => match notification_type {
            NotificationType::IdlePrompt => AgentStatus::Idle,
            NotificationType::PermissionRequest | NotificationType::ElicitationDialog => {
                AgentStatus::Waiting
            }
            NotificationType::Unknown(ty) => {
                tracing::warn!("Ignoring unknown notification_type: {ty}");
                return Ok(None);
            }
        },
        HookInput::SessionStart(..) | HookInput::Stop(..) => AgentStatus::Idle,
        HookInput::Unknown => {
            tracing::warn!("Ignoring unknown hook_event_name");
            return Ok(None);
        }
    };

    let mut status_file = StatusFile::load_for_write(base_dirs)?;
    let prev = status_file.set_agent(pane_id, parent_pid, status, kind);
    status_file.save()?;
    tracing::debug!("Handled event {event:?}: {prev:?} -> {status:?}");

    // Refresh tmux status bar immediately
    if let Err(err) = Tmux::new()
        .command(RefreshClient::new().status_line())
        .output()
    {
        tracing::warn!("Failed to refresh tmux status bar: {err:#}");
    }

    Ok(Some(status))
}

/// Write terminal bell directly to the tmux pane's TTY so stdout stays protocol-clean.
fn ring_bell(pane_tty: Option<&Path>) {
    let Some(tty) = pane_tty else {
        tracing::debug!("Skipping bell: no pane_tty available");
        return;
    };

    if let Err(err) = OpenOptions::new()
        .write(true)
        .open(tty)
        .and_then(|mut f| f.write_all(b"\x07"))
    {
        tracing::warn!("Failed to ring bell on {}: {err:#}", tty.display());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::Agent;
    use amux_test::TestDirs;
    use rstest::rstest;

    fn run_hook(base_dirs: &dyn BaseStrategy, json: &str, kind: AgentKind) {
        let pane_id = PaneId::new("%0");
        let parent_pid = std::process::id();
        handle_inner(base_dirs, json.as_bytes(), pane_id, parent_pid, kind).unwrap();
    }

    fn get_agent(base_dirs: &dyn BaseStrategy) -> Option<Agent> {
        let status_file = StatusFile::load(base_dirs).unwrap();
        let pane_id = PaneId::new("%0");
        status_file.agents().get(&pane_id).cloned()
    }

    #[rstest]
    // Agent Plugins 1.1.0 core events
    #[case(
        r#"{ "hook_event_name": "SessionStart", "session_id": "s1", "cwd": "/repo" }"#,
        Some(AgentStatus::Idle)
    )]
    #[case(
        r#"{ "hook_event_name": "UserPromptSubmit", "session_id": "s1", "cwd": "/repo", "prompt": "hi" }"#,
        Some(AgentStatus::Working)
    )]
    #[case(
        r#"{ "hook_event_name": "PreToolUse", "session_id": "s1", "cwd": "/repo", "tool_use_id": "t1", "tool_name": "run_command", "tool_input": { "CommandLine": "ls" } }"#,
        Some(AgentStatus::Working)
    )]
    #[case(
        r#"{ "hook_event_name": "PreToolUse", "session_id": "s1", "cwd": "/repo", "tool_use_id": "t2", "tool_name": "ask_question", "tool_input": {} }"#,
        Some(AgentStatus::Waiting)
    )]
    #[case(
        r#"{ "hook_event_name": "PreToolUse", "session_id": "s1", "cwd": "/repo", "tool_use_id": "t3", "tool_name": "AskUserQuestion", "tool_input": {} }"#,
        Some(AgentStatus::Waiting)
    )]
    #[case(
        r#"{ "hook_event_name": "PostToolUse", "session_id": "s1", "cwd": "/repo", "tool_use_id": "t1", "tool_name": "Bash", "tool_input": {}, "tool_result": {} }"#,
        Some(AgentStatus::Working)
    )]
    #[case(
        r#"{ "hook_event_name": "PostToolUse", "session_id": "s1", "cwd": "/repo", "tool_use_id": "t2", "tool_name": "ask_question", "tool_input": {}, "tool_result": {} }"#,
        Some(AgentStatus::Working)
    )]
    #[case(
        r#"{ "hook_event_name": "Stop", "session_id": "s1", "cwd": "/repo", "continuation_active": false }"#,
        Some(AgentStatus::Idle)
    )]
    #[case(
        r#"{ "hook_event_name": "SomeFutureEvent", "session_id": "s1" }"#,
        None
    )]
    // Claude Code extension events
    #[case(
        r#"{ "hook_event_name": "PostToolUseFailure" }"#,
        Some(AgentStatus::Working)
    )]
    #[case(
        r#"{ "hook_event_name": "Notification", "notification_type": "idle_prompt" }"#,
        Some(AgentStatus::Idle)
    )]
    #[case(
        r#"{ "hook_event_name": "Notification", "notification_type": "permission_request" }"#,
        Some(AgentStatus::Waiting)
    )]
    #[case(
        r#"{ "hook_event_name": "Notification", "notification_type": "elicitation_dialog" }"#,
        Some(AgentStatus::Waiting)
    )]
    #[case(
        r#"{ "hook_event_name": "Notification", "notification_type": "some_future_type" }"#,
        None
    )]
    #[case(
        r#"{ "hook_event_name": "PermissionRequest" }"#,
        Some(AgentStatus::Waiting)
    )]
    fn hook_sets_status(#[case] json: &str, #[case] expected: Option<AgentStatus>) {
        let (_dir, base_dirs) = TestDirs::temp();

        run_hook(&base_dirs, json, AgentKind::Claude);

        let agent = get_agent(&base_dirs);
        assert_eq!(agent.as_ref().map(|a| a.status), expected, "{json}");
        if expected.is_some() {
            assert_eq!(agent.map(|a| a.kind), Some(AgentKind::Claude), "{json}");
        }
    }
}
