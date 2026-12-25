use std::sync::Arc;
use std::time::Duration;

use pu_core::protocol::{
    SimApp, SimDriver, SimInputEvent, SimKind, SimPlatform, SimPower, SimTouchPhase,
};
use tokio::sync::mpsc;
use tokio::time::timeout;

use super::*;
use crate::viewer::fake_daemon::{FakeDaemon, WAIT, assert_request};

fn sink() -> (
    crate::viewer::stream::Sink<SimEvent>,
    mpsc::UnboundedReceiver<SimEvent>,
) {
    let (tx, rx) = mpsc::unbounded_channel();
    (
        Arc::new(move |event| {
            let _ = tx.send(event);
        }),
        rx,
    )
}

async fn next(seen: &mut mpsc::UnboundedReceiver<SimEvent>) -> SimEvent {
    timeout(WAIT, seen.recv())
        .await
        .expect("timed out waiting for the session")
        .expect("session sink closed")
}

fn options() -> SimOptions {
    let mut options = SimOptions::new("/p", "S1");
    options.timing.fast_delay = Duration::from_millis(10);
    options.timing.slow_delay = Duration::from_millis(40);
    options
}

fn sim(power: SimPower) -> SimInfo {
    SimInfo {
        sim_id: "S1".into(),
        name: "Pixel 9".into(),
        platform: SimPlatform::Android,
        kind: SimKind::Simulator,
        os_version: "16".into(),
        made_by_purepoint: true,
        power,
        driver: SimDriver::Agent,
        claim: None,
        viewers: 1,
        screen: None,
        appearance: None,
        recording: false,
        progress: None,
        problem: None,
        buttons: Vec::new(),
    }
}

#[tokio::test]
async fn given_a_simulator_should_attach_stream_frames_and_send_ops_as_the_person() {
    let mut daemon = FakeDaemon::start();
    let (sink, mut seen) = sink();
    let session = SimSession::start(daemon.client(), options(), sink);

    let mut conn = daemon.accept().await;
    assert_request(
        conn.request().await,
        serde_json::json!({"type": "sim_attach", "project_root": "/p", "sim_id": "S1"}),
    );
    conn.send(&Response::SimAttached {
        sim: sim(SimPower::On),
    })
    .await;
    assert_eq!(
        next(&mut seen).await,
        SimEvent::Sim {
            sim: Box::new(sim(SimPower::On))
        }
    );
    assert_eq!(next(&mut seen).await, SimEvent::Live);

    conn.send(&Response::SimFrame {
        sim_id: "S1".into(),
        seq: 1,
        data: "/9j/".into(),
        width: 1080,
        height: 2400,
        rotation: 270,
    })
    .await;
    assert_eq!(
        next(&mut seen).await,
        SimEvent::Frame {
            seq: 1,
            data: "/9j/".into(),
            width: 1080,
            height: 2400,
            rotation: 270
        }
    );

    session.send_on(
        SimOp::Input {
            sim_id: None,
            event: SimInputEvent::Touch {
                phase: SimTouchPhase::Begin,
                x: 0.5,
                y: 0.25,
                x2: None,
                y2: None,
            },
        },
        1,
    );
    assert_request(
        conn.request().await,
        serde_json::json!({
            "type": "sim",
            "project_root": "/p",
            "op": {"action": "input", "sim_id": null, "event": {"kind": "touch", "phase": "begin", "x": 0.5, "y": 0.25}}
        }),
    );

    // Turned off: the stream stays, and says so.
    conn.send(&Response::SimState {
        sim: sim(SimPower::Off),
    })
    .await;
    assert_eq!(
        next(&mut seen).await,
        SimEvent::Sim {
            sim: Box::new(sim(SimPower::Off))
        }
    );

    conn.send(&Response::SimScreenshot {
        sim_id: "S1".into(),
        path: "/shots/1.png".into(),
    })
    .await;
    assert_eq!(
        next(&mut seen).await,
        SimEvent::Saved {
            what: Saved::Screenshot,
            path: "/shots/1.png".into()
        }
    );

    conn.send(&Response::Error {
        code: "SIM_NO_BUTTON".into(),
        message: "No such button".into(),
        detail: None,
    })
    .await;
    assert_eq!(
        next(&mut seen).await,
        SimEvent::Notice {
            code: "SIM_NO_BUTTON".into(),
            message: "No such button".into()
        }
    );
}

#[tokio::test]
async fn given_an_attach_to_a_simulator_that_is_gone_should_close_as_removed() {
    // The engine answers an attach to a simulator that no longer exists with `sim_closed`.
    let mut daemon = FakeDaemon::start();
    let (sink, mut seen) = sink();
    let _session = SimSession::start(daemon.client(), options(), sink);
    let mut conn = daemon.accept().await;
    conn.request().await;
    conn.send(&Response::SimClosed {
        sim_id: "S1".into(),
        reason: SimClosedReason::Removed,
        message: "No simulator S1 on this machine".into(),
    })
    .await;
    assert_eq!(
        next(&mut seen).await,
        SimEvent::Closed {
            reason: SimClosedReason::Removed,
            message: "No simulator S1 on this machine".into()
        }
    );
}

#[tokio::test]
async fn given_any_other_refused_attach_should_fail_as_an_error_not_a_removed_simulator() {
    let mut daemon = FakeDaemon::start();
    let (sink, mut seen) = sink();
    let _session = SimSession::start(daemon.client(), options(), sink);
    let mut conn = daemon.accept().await;
    conn.request().await;
    conn.send(&Response::Error {
        code: "SIM_UNAVAILABLE".into(),
        message: "This Mac cannot list simulators right now".into(),
        detail: None,
    })
    .await;
    assert_eq!(
        next(&mut seen).await,
        SimEvent::Failed {
            code: "SIM_UNAVAILABLE".into(),
            message: "This Mac cannot list simulators right now".into()
        }
    );
}

#[tokio::test]
async fn given_sim_closed_should_end_the_session() {
    let mut daemon = FakeDaemon::start();
    let (sink, mut seen) = sink();
    let _session = SimSession::start(daemon.client(), options(), sink);
    let mut conn = daemon.accept().await;
    conn.request().await;
    conn.send(&Response::SimAttached {
        sim: sim(SimPower::On),
    })
    .await;
    next(&mut seen).await;
    assert_eq!(next(&mut seen).await, SimEvent::Live);
    conn.send(&Response::SimClosed {
        sim_id: "S1".into(),
        reason: SimClosedReason::InUse,
        message: "An agent of another project is using it".into(),
    })
    .await;
    assert_eq!(
        next(&mut seen).await,
        SimEvent::Closed {
            reason: SimClosedReason::InUse,
            message: "An agent of another project is using it".into()
        }
    );
}

#[tokio::test]
async fn given_a_dropped_stream_should_reattach_and_replay_the_last_size() {
    let mut daemon = FakeDaemon::start();
    let (sink, mut seen) = sink();
    let session = SimSession::start(daemon.client(), options(), sink);
    session.send(SimOp::Resize {
        sim_id: None,
        width: 600,
        height: 1300,
    });

    let mut conn = daemon.accept().await;
    conn.request().await;
    conn.send(&Response::SimAttached {
        sim: sim(SimPower::On),
    })
    .await;
    next(&mut seen).await;
    assert_eq!(next(&mut seen).await, SimEvent::Live);
    let resize = serde_json::json!({
        "type": "sim",
        "project_root": "/p",
        "op": {"action": "resize", "sim_id": null, "width": 600, "height": 1300}
    });
    assert_request(conn.request().await, resize.clone());

    drop(conn);
    assert!(matches!(
        next(&mut seen).await,
        SimEvent::Retrying { attempt: 1, .. }
    ));
    let mut conn = daemon.accept().await;
    conn.request().await;
    conn.send(&Response::SimAttached {
        sim: sim(SimPower::On),
    })
    .await;
    next(&mut seen).await;
    assert_eq!(next(&mut seen).await, SimEvent::Live);
    assert_request(conn.request().await, resize);
}

#[tokio::test]
async fn given_a_refused_size_should_not_replay_it_after_a_reconnect() {
    let mut daemon = FakeDaemon::start();
    let (sink, mut seen) = sink();
    let session = SimSession::start(daemon.client(), options(), sink);
    session.send(SimOp::Resize {
        sim_id: None,
        width: 600,
        height: 1300,
    });
    let mut conn = daemon.accept().await;
    conn.request().await;
    conn.send(&Response::SimAttached {
        sim: sim(SimPower::On),
    })
    .await;
    next(&mut seen).await;
    assert_eq!(next(&mut seen).await, SimEvent::Live);
    conn.request().await; // the size
    conn.send(&Response::Error {
        code: "not_granted".into(),
        message: "Not allowed".into(),
        detail: None,
    })
    .await;
    assert!(matches!(next(&mut seen).await, SimEvent::Notice { .. }));

    drop(conn);
    assert!(matches!(next(&mut seen).await, SimEvent::Retrying { .. }));
    let mut conn = daemon.accept().await;
    conn.request().await;
    conn.send(&Response::SimAttached {
        sim: sim(SimPower::On),
    })
    .await;
    next(&mut seen).await;
    assert_eq!(next(&mut seen).await, SimEvent::Live);
    // An ack is the next thing written: no size went before it.
    session.send_on(
        SimOp::FrameAck {
            sim_id: None,
            seq: 1,
        },
        2,
    );
    assert_request(
        conn.request().await,
        serde_json::json!({
            "type": "sim",
            "project_root": "/p",
            "op": {"action": "frame_ack", "sim_id": null, "seq": 1}
        }),
    );
}

#[tokio::test]
async fn given_a_refusal_that_passes_should_attach_again_not_end() {
    for code in crate::viewer::stream::PASSING_CODES {
        let mut daemon = FakeDaemon::start();
        let (sink, mut seen) = sink();
        let _session = SimSession::start(daemon.client(), options(), sink);
        let mut conn = daemon.accept().await;
        conn.request().await;
        conn.send(&Response::Error {
            code: code.into(),
            message: "for now".into(),
            detail: None,
        })
        .await;
        assert!(
            matches!(next(&mut seen).await, SimEvent::Retrying { attempt: 1, .. }),
            "{code}"
        );
        let mut again = daemon.accept().await;
        again.request().await;
        again
            .send(&Response::SimAttached {
                sim: sim(SimPower::On),
            })
            .await;
        next(&mut seen).await;
        assert_eq!(next(&mut seen).await, SimEvent::Live, "{code}");
    }
}

#[tokio::test]
async fn given_a_refusal_right_after_attaching_should_fail_with_try_again_not_a_notice() {
    let mut daemon = FakeDaemon::start();
    let (sink, mut seen) = sink();
    let _session = SimSession::start(daemon.client(), options(), sink);
    let mut conn = daemon.accept().await;
    conn.request().await;
    conn.send(&Response::SimAttached {
        sim: sim(SimPower::On),
    })
    .await;
    next(&mut seen).await;
    assert_eq!(next(&mut seen).await, SimEvent::Live);
    conn.send(&Response::Error {
        code: "SIM_UNAVAILABLE".into(),
        message: "Simulators can't be listed right now.".into(),
        detail: None,
    })
    .await;
    assert_eq!(
        next(&mut seen).await,
        SimEvent::Failed {
            code: "SIM_UNAVAILABLE".into(),
            message: "Simulators can't be listed right now.".into()
        }
    );
}

#[tokio::test]
async fn given_an_error_once_the_stream_has_begun_should_be_a_notice_and_go_on() {
    let mut daemon = FakeDaemon::start();
    let (sink, mut seen) = sink();
    let session = SimSession::start(daemon.client(), options(), sink);
    let mut conn = daemon.accept().await;
    conn.request().await;
    conn.send(&Response::SimAttached {
        sim: sim(SimPower::On),
    })
    .await;
    next(&mut seen).await;
    assert_eq!(next(&mut seen).await, SimEvent::Live);
    conn.send(&Response::SimState {
        sim: sim(SimPower::On),
    })
    .await;
    next(&mut seen).await;
    conn.send(&Response::Error {
        code: "SIM_FAILED".into(),
        message: "It would not turn.".into(),
        detail: None,
    })
    .await;
    assert_eq!(
        next(&mut seen).await,
        SimEvent::Notice {
            code: "SIM_FAILED".into(),
            message: "It would not turn.".into()
        }
    );
    // Still live: an op written now reaches the daemon on the same connection.
    session.send_on(
        SimOp::Rotate {
            sim_id: None,
            orientation: None,
            left: true,
        },
        1,
    );
    assert_request(
        conn.request().await,
        serde_json::json!({"type": "sim", "project_root": "/p",
            "op": {"action": "rotate", "sim_id": null, "orientation": null, "left": true}}),
    );
}

#[tokio::test]
async fn given_an_install_on_the_stream_should_report_the_app_it_answered() {
    let mut daemon = FakeDaemon::start();
    let (sink, mut seen) = sink();
    let session = SimSession::start(daemon.client(), options(), sink);
    let mut conn = daemon.accept().await;
    conn.request().await;
    conn.send(&Response::SimAttached {
        sim: sim(SimPower::On),
    })
    .await;
    next(&mut seen).await;
    assert_eq!(next(&mut seen).await, SimEvent::Live);
    session.send_on(
        SimOp::Install {
            sim_id: None,
            path: "C:\\drops\\a\\app.apk".into(),
        },
        1,
    );
    conn.request().await;
    conn.send(&Response::SimApps {
        sim_id: "S1".into(),
        apps: vec![SimApp {
            app_id: "com.example.app".into(),
            name: "Example".into(),
        }],
    })
    .await;
    assert_eq!(
        next(&mut seen).await,
        SimEvent::Apps {
            apps: vec![SimApp {
                app_id: "com.example.app".into(),
                name: "Example".into()
            }]
        }
    );
    // A plain ok tells nothing: the next event is what follows it.
    conn.send(&Response::Ok).await;
    conn.send(&Response::SimApps {
        sim_id: "S1".into(),
        apps: vec![],
    })
    .await;
    assert_eq!(next(&mut seen).await, SimEvent::Apps { apps: vec![] });
}
