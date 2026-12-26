//! Where the person's browser comes back to when they sign in to a tool of their own (TOOL-7).
//! The page asks the tool's daemon where to sign in, and hands it where the browser went.

use std::collections::HashMap;
use std::sync::Mutex;

use pu_transport::sign_in::Return;
use tauri::State;
use tokio::sync::oneshot;

/// The sign-ins the page waits for, by address; dropping one ends it.
#[derive(Default)]
pub struct SignInState(Mutex<HashMap<String, Begun>>);

enum Begun {
    Open(Return),
    Waited(#[allow(dead_code)] oneshot::Sender<()>),
}

impl SignInState {
    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<String, Begun>> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn clear(&self) {
        self.lock().clear();
    }

    async fn open(&self) -> std::io::Result<String> {
        let back = Return::open().await?;
        let address = back.address();
        self.lock().insert(address.clone(), Begun::Open(back));
        Ok(address)
    }

    /// Where the browser went; `None` once the person gave up.
    async fn wait(&self, address: &str) -> std::io::Result<Option<String>> {
        let (ends, ended) = oneshot::channel();
        let back = {
            let mut all = self.lock();
            match all.remove(address) {
                Some(Begun::Open(back)) => {
                    all.insert(address.to_owned(), Begun::Waited(ends));
                    back
                }
                _ => return Ok(None),
            }
        };
        let went = tokio::select! {
            went = back.wait() => went.map(Some),
            _ = ended => Ok(None),
        };
        self.lock().remove(address);
        went
    }
}

/// Where the sign-in shall send the browser.
#[tauri::command]
pub async fn sign_in_open(state: State<'_, SignInState>) -> Result<String, String> {
    state.open().await.map_err(|error| error.to_string())
}

#[tauri::command]
pub async fn sign_in_wait(
    state: State<'_, SignInState>,
    address: String,
) -> Result<Option<String>, String> {
    state
        .wait(&address)
        .await
        .map_err(|error| error.to_string())
}

#[tauri::command]
pub fn sign_in_cancel(state: State<'_, SignInState>, address: String) {
    state.lock().remove(&address);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn given_a_person_who_gives_up_should_stop_waiting() {
        let state = SignInState::default();
        let address = state.open().await.unwrap();
        let (went, ()) = tokio::join!(state.wait(&address), async {
            tokio::task::yield_now().await;
            state.lock().remove(&address);
        });
        assert_eq!(went.unwrap(), None);
        assert_eq!(state.wait(&address).await.unwrap(), None);
    }
}
