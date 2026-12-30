//! Fake engines and a fake machine, for the rules' tests and the pane stream's.

use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use pu_core::protocol::{
    SimApp, SimAppearance, SimButton, SimDecision, SimOrientation, SimPermission, SimPlace,
    SimPlatform, SimTextSize, SimTouchPhase,
};

use super::seams::*;
use super::{SimError, SimManager, SimResult};

fn ok<T: Send + 'static>(value: T) -> Fut<'static, T> {
    Box::pin(async move { Ok(value) })
}

/// A handle: its clones are the same fake.
#[derive(Clone, Default)]
pub struct Fake(Arc<State>);

impl std::ops::Deref for Fake {
    type Target = State;

    fn deref(&self) -> &State {
        &self.0
    }
}

#[derive(Default)]
pub struct State {
    pub machines: Mutex<Vec<Machine>>,
    pub boots: AtomicUsize,
    pub inputs: Mutex<Vec<ScreenInput>>,
    pub video: Mutex<Option<u32>>,
    pub events: Mutex<Option<ScreenEvents>>,
    pub opened: AtomicUsize,
    pub prepared: AtomicUsize,
    pub nodes: Mutex<Vec<Node>>,
    pub typed: Mutex<Vec<(String, String)>>,
    pub readied: AtomicUsize,
    pub stopped: AtomicUsize,
    pub finished: AtomicUsize,
    /// How long stopping a recording takes.
    pub finish_ms: AtomicU64,
    /// The boot the engine first knew each simulator by, as the real one keeps it.
    pub kept: Mutex<HashMap<String, Option<String>>>,
    /// Which simulators the engine was made to forget.
    pub retired: Mutex<Vec<String>>,
    pub cannot_retire: AtomicBool,
    /// How long listing the machine's simulators takes.
    pub list_ms: AtomicU64,
    /// How long typing a character takes.
    pub type_ms: AtomicU64,
    /// How far behind the engine is with touches.
    pub touch_ms: AtomicU64,
    /// How much longer than a moment starting one takes.
    pub boot_ms: AtomicU64,
    pub cannot_finish: AtomicBool,
    /// As iPhone apps are.
    pub never_upside_down: AtomicBool,
    /// Text sent to it goes nowhere.
    pub deaf: AtomicBool,
    /// What the field reads after each of the next texts, where that is not the text alone.
    pub reads_next: Mutex<std::collections::VecDeque<String>>,
    /// What the field reads at each of the next looks; `None` where nothing can be read.
    pub looks_next: Mutex<std::collections::VecDeque<Option<String>>>,
    /// It loses its connection when it is sent text.
    pub loses_text: AtomicBool,
    /// Why it refuses text, if it does.
    pub refuses_text: Mutex<Option<String>>,
    pub cannot_ready: AtomicBool,
    pub cannot_lock: AtomicBool,
    /// How long getting ready takes.
    pub ready_ms: AtomicU64,
    pub cannot_list: AtomicBool,
    /// How long reading the screen, its apps or its logs takes.
    pub look_ms: AtomicU64,
    /// How many of the next looks fail.
    pub blind: AtomicUsize,
    /// The PNG its screenshots are, if they are any.
    pub png: Mutex<Vec<u8>>,
    /// The app an install says it was.
    pub installs: Mutex<Option<SimApp>>,
    /// What was set or done, in words.
    pub done: Mutex<Vec<String>>,
    /// How often leftovers were cleared, and engines had been made ready by then.
    pub cleared: Mutex<Vec<usize>>,
}

impl Fake {
    fn does(&self, what: String) -> Fut<'static, ()> {
        self.done.lock().unwrap().push(what);
        ok(())
    }

    async fn slow(&self, ms: &AtomicU64) {
        let ms = ms.load(Ordering::SeqCst);
        if ms > 0 {
            tokio::time::sleep(std::time::Duration::from_millis(ms)).await;
        }
    }

    /// Answers after as long as reading the screen takes.
    fn slowly<'a, T: Send + 'a>(&self, answer: T) -> Fut<'a, T> {
        let ms = self.look_ms.load(Ordering::SeqCst);
        Box::pin(async move {
            tokio::time::sleep(std::time::Duration::from_millis(ms)).await;
            Ok(answer)
        })
    }

    pub fn with(names: &[(&str, bool)]) -> Self {
        let fake = Self::default();
        *fake.machines.lock().unwrap() =
            names.iter().map(|(name, on)| machine(name, *on)).collect();
        fake.show(&[("Home", 600.0)]);
        fake
    }

    /// Turned on or off by the person, outside PurePoint.
    pub fn person_turns(&self, id: &str, on: bool) {
        let boot = self.boots.fetch_add(1, Ordering::SeqCst);
        let mut machines = self.machines.lock().unwrap();
        let machine = machines.iter_mut().find(|m| m.id == id).unwrap();
        machine.on = on;
        machine.starting = false;
        machine.boot = on.then(|| format!("boot-{boot}"));
    }

    pub fn is_on(&self, id: &str) -> bool {
        let machines = self.machines.lock().unwrap();
        machines.iter().any(|m| m.id == id && m.on)
    }

    pub fn emit(&self, event: ScreenEvent) {
        let events = self.events.lock().unwrap().clone().expect("a live screen");
        events(event);
    }

    pub fn picture(&self, data: &str) {
        self.emit(ScreenEvent::Picture(Picture {
            data: data.into(),
            width: 400,
            height: 800,
        }));
    }

    pub fn show(&self, labels: &[(&str, f64)]) {
        *self.nodes.lock().unwrap() = labels
            .iter()
            .map(|(label, y)| Node {
                kind: "button".into(),
                label: (*label).into(),
                rect: Rect {
                    x: 100.0,
                    y: *y,
                    width: 200.0,
                    height: 40.0,
                },
                enabled: true,
                maybe_hint: false,
                ..Node::default()
            })
            .collect();
    }

    /// Where fingers came down and lifted.
    pub fn touches(&self) -> Vec<(SimTouchPhase, (f64, f64))> {
        let inputs = self.inputs.lock().unwrap();
        inputs
            .iter()
            .filter_map(|input| match input {
                ScreenInput::Touch { phase, at, .. } => Some((*phase, *at)),
                _ => None,
            })
            .collect()
    }

    pub fn manager(&self, run: &Path) -> SimManager {
        SimManager::new(
            vec![Platform {
                host: Arc::new(self.clone()),
                screens: Arc::new(self.clone()),
                control: Arc::new(self.clone()),
            }],
            SimDirs {
                shared: run.join("shared"),
                run: run.join("run"),
            },
        )
    }
}

pub fn machine(id: &str, on: bool) -> Machine {
    Machine {
        id: id.into(),
        name: id.into(),
        os_version: "26.3".into(),
        on,
        starting: false,
        iphone: true,
        boot: on.then(|| "the person's".into()),
    }
}

impl Host for Fake {
    fn platform(&self) -> SimPlatform {
        SimPlatform::Ios
    }

    fn missing(&self) -> Option<String> {
        None
    }

    fn buttons(&self) -> Vec<SimButton> {
        super::buttons(SimPlatform::Ios)
    }

    fn list(&self) -> Fut<'_, Vec<Machine>> {
        Box::pin(async move {
            self.slow(&self.list_ms).await;
            if self.cannot_list.load(Ordering::SeqCst) {
                return Err(SimError::new("SIM_TIMEOUT", "simctl took too long"));
            }
            Ok(self.machines.lock().unwrap().clone())
        })
    }

    fn create(&self) -> Fut<'_, String> {
        Box::pin(async move {
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            let mut machines = self.machines.lock().unwrap();
            let id = format!("made-{}", machines.len());
            machines.push(machine(&id, false));
            Ok(id)
        })
    }

    fn boot<'a>(&'a self, id: &'a str) -> Fut<'a, ()> {
        Box::pin(async move {
            for machine in self.machines.lock().unwrap().iter_mut() {
                machine.starting |= machine.id == id;
            }
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            self.slow(&self.boot_ms).await;
            self.person_turns(id, true);
            Ok(())
        })
    }

    fn shutdown<'a>(&'a self, id: &'a str) -> Fut<'a, ()> {
        self.person_turns(id, false);
        ok(())
    }

    fn prepare<'a>(&'a self, _: &'a str, _: bool) -> Fut<'a, ()> {
        self.prepared.fetch_add(1, Ordering::SeqCst);
        ok(())
    }

    fn size<'a>(&'a self, _: &'a str) -> Fut<'a, (f64, f64)> {
        ok((400.0, 800.0))
    }

    fn appearance<'a>(&'a self, _: &'a str) -> Fut<'a, SimAppearance> {
        ok(SimAppearance::Light)
    }

    fn set_appearance<'a>(&'a self, _: &'a str, _: SimAppearance) -> Fut<'a, ()> {
        ok(())
    }

    fn screenshot<'a>(&'a self, _: &'a str, to: &'a Path) -> Fut<'a, ()> {
        let png = self.png.lock().unwrap().clone();
        std::fs::write(to, if png.is_empty() { b"png" } else { &png[..] }).unwrap();
        self.slowly(())
    }

    fn record<'a>(&'a self, _: &'a str, to: &'a Path) -> Fut<'a, Box<dyn Recording>> {
        assert!(!to.exists(), "a recorder never replaces a file");
        std::fs::write(to, b"mp4").unwrap();
        struct Running(Fake);
        impl Recording for Running {
            fn finish(self: Box<Self>) -> Fut<'static, ()> {
                Box::pin(async move {
                    self.0.slow(&self.0.finish_ms).await;
                    self.0.finished.fetch_add(1, Ordering::SeqCst);
                    if self.0.cannot_finish.load(Ordering::SeqCst) {
                        return Err(SimError::new("SIM_FAILED", "it did not finish"));
                    }
                    Ok(())
                })
            }
        }
        ok(Box::new(Running(self.clone())) as Box<dyn Recording>)
    }

    fn install<'a>(&'a self, _: &'a str, _: &'a Path) -> Fut<'a, Option<SimApp>> {
        ok(self.installs.lock().unwrap().clone())
    }

    fn apps<'a>(&'a self, _: &'a str) -> Fut<'a, Vec<SimApp>> {
        self.slowly(Vec::new())
    }

    fn launch<'a>(&'a self, _: &'a str, _: &'a str, _: bool) -> Fut<'a, ()> {
        ok(())
    }

    fn terminate<'a>(&'a self, _: &'a str, _: &'a str) -> Fut<'a, ()> {
        ok(())
    }

    fn open_url<'a>(&'a self, _: &'a str, _: &'a str) -> Fut<'a, ()> {
        ok(())
    }

    fn set_location<'a>(&'a self, _: &'a str, at: Option<SimPlace>) -> Fut<'a, ()> {
        let at = at.map(|at| (at.latitude, at.longitude));
        self.does(format!("location {at:?}"))
    }

    fn set_text_size<'a>(&'a self, _: &'a str, size: SimTextSize) -> Fut<'a, ()> {
        self.does(format!("text {size:?}"))
    }

    fn set_permission<'a>(
        &'a self,
        _: &'a str,
        app: &'a str,
        permission: SimPermission,
        decision: SimDecision,
    ) -> Fut<'a, ()> {
        self.does(format!("{decision:?} {permission:?} {app}"))
    }

    fn push<'a>(&'a self, _: &'a str, app: &'a str, payload: &'a str) -> Fut<'a, ()> {
        self.does(format!("push {app} {payload}"))
    }

    fn shake<'a>(&'a self, _: &'a str) -> Fut<'a, ()> {
        self.does("shake".into())
    }

    fn logs<'a>(&'a self, _: &'a str, app: Option<&'a str>, lines: usize) -> Fut<'a, Vec<String>> {
        self.slowly(vec![format!("{app:?} {lines}")])
    }
}

struct FakeScreen(Fake);

impl Screen for FakeScreen {
    fn send(&self, input: ScreenInput) -> SimResult<()> {
        if let ScreenInput::Turn(to) = input
            && !(to == SimOrientation::PortraitUpsideDown
                && self.0.never_upside_down.load(Ordering::SeqCst))
        {
            self.0.emit(ScreenEvent::Turned(to));
        }
        if let ScreenInput::Mark(_) = input {
            let ms = self.0.touch_ms.load(Ordering::SeqCst);
            tokio::spawn(async move {
                tokio::time::sleep(std::time::Duration::from_millis(ms)).await;
                drop(input);
            });
            return Ok(());
        }
        let mut kept = input.clone();
        if let ScreenInput::Text(text) = &mut kept {
            // What is kept here is no text still being typed.
            let sent = std::mem::replace(text, Text::from(&**text));
            let mut nodes = self.0.nodes.lock().unwrap();
            let field = nodes.iter_mut().find(|node| node.kind == "text-field");
            if let Some(field) = field.filter(|_| !self.0.deaf.load(Ordering::SeqCst)) {
                let reads = self.0.reads_next.lock().unwrap().pop_front();
                field.value = reads.unwrap_or_else(|| text.to_string());
            }
            drop(nodes);
            let ms = self.0.type_ms.load(Ordering::SeqCst) * text.chars().count() as u64;
            let refused = self.0.refuses_text.lock().unwrap().clone();
            let result =
                (!self.0.loses_text.load(Ordering::SeqCst)).then(|| refused.map_or(Ok(()), Err));
            drop(input);
            tokio::spawn(async move {
                tokio::time::sleep(std::time::Duration::from_millis(ms)).await;
                if let Some(result) = result {
                    sent.done(result);
                }
            });
        }
        self.0.inputs.lock().unwrap().push(kept);
        Ok(())
    }

    fn video(&self, longest: Option<u32>) {
        *self.0.video.lock().unwrap() = longest;
    }

    fn outline(&self) -> Fut<'_, Vec<Node>> {
        Box::pin(async move {
            let ms = self.0.look_ms.load(Ordering::SeqCst);
            tokio::time::sleep(std::time::Duration::from_millis(ms)).await;
            let less = |left: usize| left.checked_sub(1);
            let blind = &self.0.blind;
            if (blind.fetch_update(Ordering::SeqCst, Ordering::SeqCst, less)).is_ok() {
                return Err(SimError::new("SIM_FAILED", "its outline could not be read"));
            }
            let mut nodes = self.0.nodes.lock().unwrap();
            if let Some(reads) = self.0.looks_next.lock().unwrap().pop_front() {
                let unread = || SimError::new("SIM_FAILED", "its outline could not be read");
                let reads = reads.ok_or_else(unread)?;
                let field = nodes.iter_mut().find(|node| node.kind == "text-field");
                field.unwrap().value = reads;
            }
            Ok(nodes.clone())
        })
    }

    fn can_type(&self, text: &str) -> bool {
        super::keys::can_type(text)
    }

    fn front(&self) -> Fut<'_, Option<String>> {
        ok(Some("com.example.app".into()))
    }
}

impl Screens for Fake {
    fn ready(&self, progress: Progress) -> Fut<'_, ()> {
        Box::pin(async move {
            progress("Downloading", Some(10));
            self.readied.fetch_add(1, Ordering::SeqCst);
            self.slow(&self.ready_ms).await;
            if self.cannot_ready.load(Ordering::SeqCst) {
                return Err(SimError::new("SIM_INSTALL_FAILED", "no network"));
            }
            Ok(())
        })
    }

    fn open<'a>(
        &'a self,
        id: &'a str,
        boot: Option<&'a str>,
        events: ScreenEvents,
    ) -> Fut<'a, Arc<dyn Screen>> {
        let mut kept = self.kept.lock().unwrap();
        let known = kept.entry(id.into()).or_insert(boot.map(Into::into));
        assert_eq!(known.as_deref(), boot, "touches to {id} would be lost");
        drop(kept);
        self.opened.fetch_add(1, Ordering::SeqCst);
        *self.events.lock().unwrap() = Some(events.clone());
        events(ScreenEvent::Turned(SimOrientation::Portrait));
        ok(Arc::new(FakeScreen(self.clone())) as Arc<dyn Screen>)
    }

    fn retire<'a>(&'a self, id: &'a str) -> Fut<'a, ()> {
        if !self.kept.lock().unwrap().contains_key(id) {
            return ok(());
        }
        self.retired.lock().unwrap().push(id.into());
        if self.cannot_retire.load(Ordering::SeqCst) {
            return Box::pin(async { Err(SimError::new("SIM_FAILED", "no answer")) });
        }
        self.kept.lock().unwrap().remove(id);
        let mut machines = self.machines.lock().unwrap();
        if let Some(machine) = machines.iter_mut().find(|m| m.id == id) {
            (machine.on, machine.boot) = (false, None);
        }
        ok(())
    }

    fn is_stale<'a>(&'a self, id: &'a str, boot: Option<&'a str>) -> Fut<'a, bool> {
        let kept = self.kept.lock().unwrap();
        ok(kept
            .get(id)
            .is_some_and(|known| another_boot(known.as_deref(), boot)))
    }

    fn outlives(&self) -> bool {
        true
    }

    fn stop(&self) -> Fut<'_, ()> {
        self.kept.lock().unwrap().clear();
        self.stopped.fetch_add(1, Ordering::SeqCst);
        ok(())
    }
}

impl Control for Fake {
    fn type_text<'a>(&'a self, _: &'a str, front: &'a str, text: &'a str) -> Fut<'a, ()> {
        self.typed.lock().unwrap().push((front.into(), text.into()));
        ok(())
    }

    fn lock<'a>(&'a self, _: &'a str) -> Fut<'a, ()> {
        if self.cannot_lock.load(Ordering::SeqCst) {
            return Box::pin(async { Err(SimError::new("SIM_FAILED", "no lock")) });
        }
        self.does("lock".into())
    }

    fn release<'a>(&'a self, _: &'a str) -> Fut<'a, ()> {
        ok(())
    }

    fn stop(&self) -> Fut<'_, ()> {
        let readied = self.readied.load(Ordering::SeqCst);
        self.cleared.lock().unwrap().push(readied);
        ok(())
    }
}
