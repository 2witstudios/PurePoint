//! The trial's alone: asks the daemon of this account for what PurePoint's app would, as its app
//! does. Whether it counts is for the daemon to say, by the place this lies in.
use pu_core::conversation::Decision;
use pu_core::protocol::{Request, Response};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let request = match args[..] {
        ["level", trust] => Request::ComputerTrustSet {
            trust: serde_json::from_value(trust.into())?,
        },
        ["cards", agent] => Request::ConversationGet {
            agent_id: agent.into(),
            limit: None,
            before_item_id: None,
            queue_preview: false,
        },
        ["answer", agent, card, option] => Request::ConversationRespond {
            agent_id: agent.into(),
            request_id: card.into(),
            decision: Decision {
                option_id: Some(option.into()),
                ..Decision::default()
            },
        },
        // As the app saves an entry whose command the person changed.
        ["save", name, command] => serde_json::from_value(serde_json::json!({
            "type": "own_tool_save", "change": name,
            "tool": { "name": name, "runs": { "kind": "server", "command": command, "args": ["mcp"], "env": [] } },
        }))?,
        // Whatever else the app asks, in its own words.
        ["raw", request] => serde_json::from_str(request)?,
        _ => {
            return Err(
                "raw JSON | save NAME COMMAND | level TRUST | cards AGENT | answer AGENT CARD OPTION".into(),
            );
        }
    };
    let home = std::path::PathBuf::from(std::env::var("USERPROFILE")?);
    let socket = home.join(".pu").join("daemon.sock");
    let stream = pu_transport::connect(&pu_transport::Endpoint::for_socket(&socket)?).await?;
    let (reader, mut writer) = stream.into_split();
    writer
        .write_all((serde_json::to_string(&request)? + "\n").as_bytes())
        .await?;
    let mut line = String::new();
    BufReader::new(reader).read_line(&mut line).await?;
    match serde_json::from_str(&line)? {
        Response::Conversation { snapshot, .. } => {
            println!("{}", serde_json::to_string(&snapshot.requests)?)
        }
        _ => println!("{}", line.trim()),
    }
    Ok(())
}
