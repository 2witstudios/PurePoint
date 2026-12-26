//! Where the person's browser comes back to after a sign-in on the web
//! (TOOL-5): an address on this computer that takes one answer.

use std::io;
use std::time::Duration;

use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::{TcpListener, TcpStream};

/// How long the person has to sign in: the daemon gives them as long.
const WITHIN: Duration = Duration::from_secs(15 * 60);
/// A browser opens connections that it says nothing on.
const HEAD_WITHIN: Duration = Duration::from_secs(5);
const LARGEST_HEAD: usize = 64 * 1024;
const PATH: &str = "/signed-in";

pub struct Return {
    listener: TcpListener,
    host: String,
}

impl Return {
    pub async fn open() -> io::Result<Self> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let host = format!("http://{}", listener.local_addr()?);
        Ok(Self { listener, host })
    }

    /// Where the sign-in sends the browser.
    pub fn address(&self) -> String {
        format!("{}{PATH}", self.host)
    }

    /// The whole address that the browser was sent to. It holds what the
    /// sign-in gave, so it is a secret.
    pub async fn wait(self) -> io::Result<String> {
        let answer = async {
            loop {
                let (stream, _) = self.listener.accept().await?;
                if let Some(path) = answer(stream).await {
                    return Ok(self.host + &path);
                }
            }
        };
        tokio::time::timeout(WITHIN, answer)
            .await
            .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "nobody signed in"))?
    }
}

/// Say something to the browser; what it asked for, if that ends a sign-in.
async fn answer(mut stream: TcpStream) -> Option<String> {
    let mut asked = Vec::new();
    let head = async {
        let mut part = [0; 4096];
        while !asked.windows(4).any(|end| end == b"\r\n\r\n") && asked.len() < LARGEST_HEAD {
            match stream.read(&mut part).await {
                Ok(0) | Err(_) => break,
                Ok(read) => asked.extend(&part[..read]),
            }
        }
    };
    let _ = tokio::time::timeout(HEAD_WITHIN, head).await;
    let asked = String::from_utf8_lossy(&asked);
    let path = asked
        .strip_prefix("GET ")
        .and_then(|rest| rest.split(' ').next())
        .filter(|path| path.split_once('?').is_some_and(|(path, _)| path == PATH))
        .map(str::to_owned);
    let (status, said) = match &path {
        Some(_) => (
            "200 OK",
            "You can close this page and go back to PurePoint.",
        ),
        None => ("404 Not Found", "Nothing here."),
    };
    let page = format!(
        "HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nReferrer-Policy: no-referrer\r\nConnection: close\r\n\r\n",
        said.len()
    ) + said;
    let _ = stream.write_all(page.as_bytes()).await;
    let _ = stream.shutdown().await;
    path
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn given_a_browser_that_comes_back_should_take_only_where_it_was_sent() {
        let back = Return::open().await.unwrap();
        let address = back.address();
        let host = back.host.clone();
        let ask = |path: &'static str| {
            let to = host.strip_prefix("http://").unwrap().to_owned();
            async move {
                let mut stream = TcpStream::connect(to).await.unwrap();
                let request = format!("GET {path} HTTP/1.1\r\nHost: x\r\n\r\n");
                stream.write_all(request.as_bytes()).await.unwrap();
                let mut said = String::new();
                stream.read_to_string(&mut said).await.unwrap();
                said
            }
        };
        let asks = async {
            assert!(ask("/favicon.ico").await.starts_with("HTTP/1.1 404"));
            assert!(ask("/signed-in-not?a=b").await.starts_with("HTTP/1.1 404"));
            let said = ask("/signed-in?code=a&state=b").await;
            assert!(said.starts_with("HTTP/1.1 200"));
        };
        let (went, ()) = tokio::join!(back.wait(), asks);
        assert_eq!(went.unwrap(), format!("{address}?code=a&state=b"));
    }
}
