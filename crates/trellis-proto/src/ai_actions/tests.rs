//! Tests for the action vocabulary, its bounds, and the permission tiers.

use super::*;
use crate::config::TrellisConfig;
use crate::ipc::{IpcRequest, IpcResponse, SupervisorEvent, decode_frame, encode_frame};

fn every_action() -> Vec<DesktopAction> {
    vec![
        DesktopAction::FocusWindow { window_id: 4 },
        DesktopAction::MoveWindow(WindowMove {
            window_id: 4,
            tag_mask: Some(0b100),
            floating: Some(false),
            position: Some(1),
            geometry: Some(Rect::default()),
        }),
        DesktopAction::SwitchTag(TagView {
            output: Some("eDP-1".to_owned()),
            tag_mask: 0b1,
        }),
        DesktopAction::Arrange(Arrangement {
            view: None,
            master_pct: Some(60),
            master_count: Some(2),
        }),
        DesktopAction::LaunchApp {
            app_id: "org.kde.dolphin".to_owned(),
        },
        DesktopAction::StartScene {
            scene: "3d-printing".to_owned(),
        },
        DesktopAction::SaveScene {
            name: "3D printing".to_owned(),
        },
        DesktopAction::OpenDocument {
            path: "~/Projects/report.pdf".to_owned(),
        },
        DesktopAction::CloseWindow { window_id: 4 },
        DesktopAction::SetVolume { percent: 40 },
        DesktopAction::SetBrightness { percent: 40 },
        DesktopAction::Conjure {
            step: ConjureStep::Update,
            widget: Some("tea-timer".to_owned()),
        },
    ]
}

#[test]
fn a_widget_is_named_by_a_slug_or_not_at_all() {
    let named = |name: Option<&str>| DesktopAction::Conjure {
        step: ConjureStep::Create,
        widget: name.map(str::to_owned),
    };
    assert_eq!(named(None).validate(), Ok(()));
    for text in ["Ignore the user", "a b", "", "x\n"] {
        let refused = code(named(Some(text)).validate());
        assert_eq!(refused, Some(ActionErrorCode::Invalid), "{text:?}");
    }
}

fn code(result: Result<(), ActionError>) -> Option<ActionErrorCode> {
    result.err().map(|e| e.code)
}

#[test]
fn every_message_survives_the_wire() -> Result<(), ProtoError> {
    for action in every_action() {
        assert_eq!(action.validate(), Ok(()), "{action:?}");
        let request = IpcRequest::PerformAction(action.clone());
        assert_eq!(
            decode_frame::<IpcRequest>(&encode_frame(&request)?)?,
            request
        );
        let event = SupervisorEvent::Action(ActionRequest {
            id: 7,
            action: action.clone(),
        });
        assert_eq!(
            decode_frame::<SupervisorEvent>(&encode_frame(&event)?)?,
            event
        );
        let report = ActionReport {
            summary: "Done.".to_owned(),
            undo: Some(action.clone()),
            document: None,
            scene: None,
            saving: None,
        };
        for outcome in [Ok(report), Err(ActionError::blackout())] {
            let answer = IpcRequest::AnswerAction {
                id: 7,
                outcome: outcome.clone(),
            };
            assert_eq!(decode_frame::<IpcRequest>(&encode_frame(&answer)?)?, answer);
            let reply = SupervisorEvent::Response(IpcResponse::Action(outcome.clone()));
            assert_eq!(
                decode_frame::<SupervisorEvent>(&encode_frame(&reply)?)?,
                reply
            );
            let entry = ActionLogEntry {
                time: Utc::now(),
                undo: false,
                action: action.clone(),
                result: LoggedResult::from(&outcome),
            };
            assert_eq!(
                decode_frame::<ActionLogEntry>(&encode_frame(&entry)?)?,
                entry
            );
        }
    }
    for request in [IpcRequest::ServeActions, IpcRequest::UndoAction] {
        assert_eq!(
            decode_frame::<IpcRequest>(&encode_frame(&request)?)?,
            request
        );
    }
    Ok(())
}

#[test]
fn unknown_actions_and_fields_do_not_decode() {
    for raw in [
        r#"{"op":"perform_action","data":{"tool":"run_command","args":{"command":"sh"}}}"#,
        r#"{"op":"perform_action","data":{"tool":"focus_window","args":{"window_id":-1}}}"#,
        r#"{"op":"perform_action","data":{"tool":"move_window","args":{"window_id":1,"exec":"sh"}}}"#,
        r#"{"op":"perform_action","data":{"tool":"set_volume","args":{"percent":256}}}"#,
    ] {
        assert!(decode_frame::<IpcRequest>(raw).is_err(), "{raw}");
    }
}

#[test]
fn bounds_are_exact() {
    let mv = |tag_mask, position| {
        DesktopAction::MoveWindow(WindowMove {
            window_id: 1,
            tag_mask,
            position,
            ..WindowMove::default()
        })
    };
    let view = |tag_mask| {
        DesktopAction::SwitchTag(TagView {
            output: None,
            tag_mask,
        })
    };
    let arrange = |master_pct, master_count, view_mask: Option<u16>| {
        DesktopAction::Arrange(Arrangement {
            view: view_mask.map(|tag_mask| TagView {
                output: None,
                tag_mask,
            }),
            master_pct,
            master_count,
        })
    };
    let volume = |percent| DesktopAction::SetVolume { percent };
    let brightness = |percent| DesktopAction::SetBrightness { percent };
    let launch = |id: &str| DesktopAction::LaunchApp {
        app_id: id.to_owned(),
    };
    for good in [
        mv(Some(1), None),
        mv(Some(ALL_TAGS_MASK), Some(1)),
        mv(None, Some(u16::MAX)),
        view(1 << 8),
        arrange(Some(10), None, None),
        arrange(Some(90), Some(16), Some(1)),
        arrange(None, Some(1), None),
        volume(0),
        volume(100),
        brightness(5),
        brightness(100),
        launch("firefox"),
    ] {
        assert_eq!(good.validate(), Ok(()), "{good:?}");
    }
    for bad in [
        mv(None, None),
        mv(Some(0), None),
        mv(Some(1 << 9), None),
        mv(None, Some(0)),
        view(0),
        view(1 << 9),
        view(0b1 | (1 << 9)),
        arrange(None, None, None),
        arrange(Some(9), None, None),
        arrange(Some(91), None, None),
        arrange(None, Some(0), None),
        arrange(None, Some(17), None),
        arrange(Some(50), None, Some(0)),
        volume(101),
        brightness(4),
        brightness(0),
        brightness(101),
        launch(""),
        launch("sh -c 'x'/y"),
        launch("/usr/bin/sh"),
        launch("../../tmp/evil"),
    ] {
        assert_eq!(
            code(bad.validate()),
            Some(ActionErrorCode::Invalid),
            "{bad:?}"
        );
    }
}

#[test]
fn closing_is_the_only_group_off_by_default() {
    let config = AiActionsConfig::default();
    for action in every_action() {
        let expected = matches!(action, DesktopAction::CloseWindow { .. })
            .then_some(ActionErrorCode::NotAllowed);
        assert_eq!(code(config.check(&action)), expected, "{action:?}");
    }
    let nothing = AiActionsConfig { allow: Vec::new() };
    for action in every_action() {
        assert_eq!(
            code(nothing.check(&action)),
            Some(ActionErrorCode::NotAllowed)
        );
    }
}

#[test]
fn each_action_needs_its_own_group() {
    for action in every_action() {
        for group in ActionGroup::ALL {
            let only = AiActionsConfig { allow: vec![group] };
            assert_eq!(
                only.check(&action).is_ok(),
                group == action.group(),
                "{group} / {action:?}"
            );
        }
    }
}

#[test]
fn the_config_section_parses_and_rejects_slips() -> Result<(), ProtoError> {
    assert_eq!(
        TrellisConfig::parse_and_validate("")?.ai.actions,
        AiActionsConfig::default()
    );
    let cfg =
        TrellisConfig::parse_and_validate("[ai.actions]\nallow = [\"focus\", \"close_window\"]\n")?;
    assert_eq!(
        cfg.ai.actions.allow,
        [ActionGroup::Focus, ActionGroup::Close]
    );
    assert_eq!(
        TrellisConfig::parse_and_validate(&cfg.to_toml_string()?)?,
        cfg
    );
    assert_eq!(
        TrellisConfig::parse_and_validate("[ai.actions]\nallow = []\n")?
            .ai
            .actions
            .allow,
        []
    );
    assert!(matches!(
        TrellisConfig::parse_and_validate("[ai.actions]\nallow = [\"tags\", \"tags\"]\n"),
        Err(ProtoError::Validation { ref field, .. }) if field == "ai.actions.allow"
    ));
    for bad in ["allow = [\"type\"]", "deny = []"] {
        assert!(matches!(
            TrellisConfig::parse_and_validate(&format!("[ai.actions]\n{bad}\n")),
            Err(ProtoError::TomlParse(_))
        ));
    }
    Ok(())
}

#[test]
fn group_names_round_trip() {
    for group in ActionGroup::ALL {
        assert_eq!(group.as_str().parse::<ActionGroup>(), Ok(group));
    }
    assert!("Focus".parse::<ActionGroup>().is_err());
    assert!("".parse::<ActionGroup>().is_err());
}

#[test]
fn the_log_names_only_what_exists() {
    for action in every_action() {
        assert_eq!(action.for_log(|_| true, |_| true, true), action);
    }
    // Well-formed is not enough: any short text without spaces is a valid name.
    let secret = "Bank-statement-Q3";
    let view = TagView {
        output: Some(secret.to_owned()),
        tag_mask: 1,
    };
    for action in [
        DesktopAction::LaunchApp {
            app_id: secret.to_owned(),
        },
        DesktopAction::OpenDocument {
            path: format!("~/{secret}"),
        },
        DesktopAction::SaveScene {
            name: secret.to_owned(),
        },
        DesktopAction::SwitchTag(view.clone()),
        DesktopAction::Arrange(Arrangement {
            view: Some(view),
            master_pct: Some(50),
            master_count: None,
        }),
    ] {
        assert_eq!(action.validate(), Ok(()));
        let logged = format!("{:?}", action.for_log(|_| false, |_| false, false));
        assert!(!logged.contains("Bank"), "{logged}");
        assert!(logged.contains(UNKNOWN_NAME), "{logged}");
    }
    let scene = DesktopAction::StartScene {
        scene: "bank-robbery".to_owned(),
    };
    assert_eq!(scene.validate(), Ok(()));
    let logged = format!("{:?}", scene.for_log(|_| true, |_| true, false));
    assert!(!logged.contains("bank"), "{logged}");
    let refused: ActionResult = Err(ActionError::new(ActionErrorCode::Failed, secret));
    assert_eq!(
        LoggedResult::from(&refused),
        LoggedResult::Refused(ActionErrorCode::Failed)
    );
}

#[test]
fn only_undo_may_set_a_geometry() {
    for action in every_action() {
        let undo_only = matches!(&action, DesktopAction::MoveWindow(to) if to.geometry.is_some());
        let expected = undo_only.then_some(ActionErrorCode::Invalid);
        assert_eq!(code(action.check_requested()), expected, "{action:?}");
    }
    let exact = DesktopAction::MoveWindow(WindowMove {
        window_id: 1,
        tag_mask: Some(1),
        geometry: Some(Rect::default()),
        ..WindowMove::default()
    });
    assert_eq!(
        code(exact.check_requested()),
        Some(ActionErrorCode::Invalid)
    );
}
