//! Who is at the other end of a local connection (ROLE-1): settled before its
//! first request is answered, and looked at again for each one after it.

use std::sync::Arc;

use pu_core::protocol::{Request, Response};
use tokio::task::JoinHandle;

use crate::audit::Entry;
use crate::callers::{Known, Refusal};
use crate::engine::Engine;
use crate::principal::Principal;
#[cfg(windows)]
use crate::win_proc::NotHeld;

pub(super) struct Caller {
    /// Finds out who its process is, until it says who it is, or asks for
    /// something.
    process: Option<JoinHandle<Result<Known, Refusal>>>,
    principal: Principal,
    /// Its process, as it connected, or why that isn't known.
    #[cfg(windows)]
    held: Result<crate::win_proc::Held, NotHeld>,
    /// The request that it still has to prove to be the app's.
    #[cfg(any(target_os = "macos", test))]
    proving: Option<crate::app_proof::Proving>,
    /// It proved the last one, or on Windows is the app that may ask for it.
    proven: bool,
}

/// What a line from the caller comes to.
pub(super) enum Said {
    /// Nothing to answer.
    Identified,
    /// The line of the audit goes with the answer.
    Request(Box<Request>, Option<Entry>),
    /// Not a request, or not from there. The next line may be one.
    Unreadable(Refusal, Option<Entry>),
    /// It may ask for nothing: tell it, and close.
    Refused(Refusal),
}

#[cfg(windows)]
fn held(pid: Option<u32>) -> Result<crate::win_proc::Held, NotHeld> {
    let held = pid.ok_or(NotHeld::Unnamed);
    held.and_then(crate::win_proc::Held::caller)
        .inspect_err(|why| match why {
            // Ordinary: a hook that says something and ends.
            NotHeld::Gone => tracing::debug!(?pid, "a caller ended at once"),
            NotHeld::Unnamed => tracing::warn!("the pipe doesn't say which process connected"),
            // Said there, with its times.
            NotHeld::JustNow => {}
            NotHeld::Unsaid(code) => {
                tracing::warn!(
                    ?pid,
                    code,
                    "Windows doesn't say which program a caller runs"
                );
            }
        })
}

impl Caller {
    /// The caller whose process is `pid`, as the system names it. It is looked
    /// at now: it may be gone by the time its request is read.
    pub(super) fn of(engine: &Engine, pid: Option<u32>) -> Self {
        let callers = Arc::clone(engine.callers());
        Self {
            process: Some(tokio::spawn(async move { callers.by_process(pid).await })),
            principal: Principal::Local,
            #[cfg(windows)]
            held: held(pid),
            #[cfg(any(target_os = "macos", test))]
            proving: None,
            proven: false,
        }
    }

    #[cfg(windows)]
    fn program(&self) -> Result<&std::path::Path, NotHeld> {
        let held = self.held.as_ref().map_err(|why| *why)?;
        held.program().ok_or(NotHeld::Gone)
    }

    /// Whether its process runs a PurePoint app, as a daemon that isn't
    /// installed can tell: by its name.
    #[cfg(windows)]
    fn is_the_app(&self) -> bool {
        let program = self.program();
        self.proven || program.is_ok_and(crate::desktop_app::is_the_app)
    }

    /// There is none for this system.
    #[cfg(not(any(windows, target_os = "macos")))]
    fn is_the_app(&self) -> bool {
        false
    }

    /// Whether what it said last was proved to be the app's.
    pub(super) fn is_proven(&self) -> bool {
        self.proven
    }

    pub(super) fn principal(&self) -> &Principal {
        &self.principal
    }

    /// Completes once the agent's run is over; `None` for the person.
    pub(super) fn over(&self, engine: &Engine) -> Option<impl Future<Output = ()> + 'static> {
        let agent = self.principal.agent()?;
        Some(Arc::clone(engine.callers()).over(agent.run_id.clone()))
    }

    /// Take `line`, sent for the mesh member `machine` or for this one.
    pub(super) async fn said(
        &mut self,
        engine: &Engine,
        line: &str,
        machine: Option<&str>,
    ) -> Said {
        let request = serde_json::from_str::<Request>(line.trim());
        let first = self.process.is_some();
        self.proven = false;
        // Whoever asks is told at once that this daemon lives. One that can't
        // be told yet, or ever, would take it for dead and start another.
        if first && matches!(request, Ok(Request::Health)) {
            return Said::Request(Box::new(Request::Health), None);
        }
        let settled = self.settle(engine, request.as_ref().ok()).await;
        if let Err(refusal) = settled {
            engine.turned_away(request.as_ref().ok(), &refusal);
            return Said::Refused(refusal);
        }
        // Where an agent can type, it could approve what it may do. An
        // agent's own request is refused where its other ones are.
        if matches!(self.principal, Principal::Terminal(_))
            && let Ok(request) = &request
            && let Some(refusal) = crate::roles::only_the_person(request)
        {
            engine.turned_away(Some(request), &refusal);
            return Said::Unreadable(Box::new(refusal), None);
        }
        // What no agent can be seen behind may still be one's.
        #[cfg(any(target_os = "macos", test))]
        if self.principal == Principal::Local
            && let Ok(request) = &request
        {
            match engine.proven(&mut self.proving, line, request).await {
                Ok(proven) => self.proven = proven,
                Err(refusal) => return Said::Unreadable(refusal, None),
            }
        }
        #[cfg(windows)]
        if self.principal == Principal::Local
            && let Ok(request) = &request
        {
            match engine.told_by_the_app(self.program(), request) {
                Ok(proven) => self.proven = proven,
                Err(refusal) => return Said::Unreadable(refusal, None),
            }
        }
        // Nor can another system tell the person from a program that it started
        // for an agent: on Linux a timer or a service, on Windows a task.
        #[cfg(not(target_os = "macos"))]
        if self.principal == Principal::Local
            && let Ok(request) = &request
            && crate::roles::says_mine(request)
            && !self.is_the_app()
        {
            let refusal = crate::roles::not_theirs_to_say_whose();
            engine.turned_away(Some(request), &refusal);
            return Said::Unreadable(Box::new(refusal), None);
        }
        match request {
            Ok(Request::Identify { .. }) if first => Said::Identified,
            Ok(request) => {
                let (asked, machine) = match &request {
                    Request::MeshPeerCall { member, request } => {
                        (&**request, Some(member.as_str()))
                    }
                    request => (request, machine),
                };
                let entry = engine.asked(&self.principal, Some(asked), machine).await;
                Said::Request(Box::new(request), entry)
            }
            Err(error) => {
                let entry = engine.asked(&self.principal, None, machine).await;
                Said::Unreadable(
                    Box::new(Response::error("PARSE_ERROR", error.to_string())),
                    entry,
                )
            }
        }
    }

    async fn settle(&mut self, engine: &Engine, request: Option<&Request>) -> Result<(), Refusal> {
        let callers = engine.callers();
        let Some(process) = self.process.take() else {
            return callers.still(&self.principal);
        };
        let process = process.await.unwrap_or_else(|error| {
            tracing::error!(%error, "could not tell who is calling");
            Err(crate::callers::unknown())
        })?;
        // A run it comes from, or a tool that a model called: `pu mcp` says so
        // in any harness, also in one that PurePoint didn't start.
        let agents = matches!(
            request,
            Some(Request::Identify { run_id, call, .. }) if run_id.is_some() || call.is_some()
        );
        // Nothing says that an agent could be behind it.
        let person = process.is_the_person() && !agents;
        self.principal = match request {
            Some(Request::Identify {
                credential,
                run_id,
                call,
            }) => {
                let mut principal = match credential {
                    Some(credential) => callers.by_credential(&process, credential)?,
                    None => {
                        let caller = callers.by_environment(process, run_id.as_deref())?;
                        if caller == Principal::Local
                            && let Some(run_id) = run_id
                            && let Some(earlier) = engine.earlier_run(run_id).await
                        {
                            earlier?
                        } else {
                            caller
                        }
                    }
                };
                if let Principal::Agent(agent) = &mut principal {
                    agent.call.clone_from(call);
                }
                principal
            }
            _ => process.caller,
        };
        if self.principal == Principal::Local && !person {
            self.principal = Principal::Terminal(Default::default());
        }
        Ok(())
    }
}
