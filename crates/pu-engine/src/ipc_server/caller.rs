//! Who is at the other end of a local connection (ROLE-1): settled before its
//! first request is answered, and looked at again for each one after it.

use pu_core::protocol::{Request, Response};

use crate::audit::Entry;
use crate::callers::{Known, Refusal};
use crate::engine::Engine;
use crate::principal::Principal;

pub(super) struct Caller {
    /// Who its process is, until it says who it is, or asks for something.
    process: Option<Result<Known, Refusal>>,
    principal: Principal,
}

/// What a line from the caller comes to.
pub(super) enum Said {
    /// Nothing to answer.
    Identified,
    /// The line of the audit goes with the answer.
    Request(Box<Request>, Option<Entry>),
    /// Not a request. The next line may be one.
    Unreadable(Response, Option<Entry>),
    /// It may ask for nothing: tell it, and close.
    Refused(Refusal),
}

impl Caller {
    /// The caller whose process is `pid`, as the system names it.
    pub(super) async fn of(engine: &Engine, pid: Option<u32>) -> Self {
        Self {
            process: Some(engine.callers().by_process(pid).await),
            principal: Principal::Local,
        }
    }

    pub(super) fn principal(&self) -> &Principal {
        &self.principal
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
        let settled = self.settle(engine, request.as_ref().ok());
        if let Err(refusal) = settled {
            engine.turned_away(request.as_ref().ok(), &refusal);
            return Said::Refused(refusal);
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
                Said::Unreadable(Response::error("PARSE_ERROR", error.to_string()), entry)
            }
        }
    }

    fn settle(&mut self, engine: &Engine, request: Option<&Request>) -> Result<(), Refusal> {
        let callers = engine.callers();
        let Some(process) = self.process.take() else {
            return callers.still(&self.principal);
        };
        let process = process?;
        self.principal = match request {
            Some(Request::Identify {
                credential,
                run_id,
                call,
            }) => {
                let mut principal = match credential {
                    Some(credential) => callers.by_credential(&process, credential)?,
                    None => callers.by_environment(process, run_id.as_deref())?,
                };
                if let Principal::Agent(agent) = &mut principal {
                    agent.call.clone_from(call);
                }
                principal
            }
            _ => process.caller,
        };
        Ok(())
    }
}
