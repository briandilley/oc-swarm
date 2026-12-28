//! Lets programs in the sandbox use the shared models of its owner, at an address of its own. The
//! server decides, and only answers requests to models. So no program needs a key.

use std::{ffi::OsString, io, time::Duration};

use swarm_protocol::{
    MODELS, MODELS_PORT, MODELS_URL,
    streams::{CantOpen, Opener, Stream, pass_answer},
};
use tokio::{
    io::{AsyncWriteExt, copy, sink},
    net::TcpStream,
    time::timeout,
};

use crate::logins::{NO_HELPER, reach};

/// How long a program may go on sending after its answer. It would miss that otherwise.
const LET_FINISH: Duration = Duration::from_secs(5);

/// Tells programs where that is.
pub fn address() -> (OsString, OsString) {
    let address = format!("http://127.0.0.1:{MODELS_PORT}");
    (MODELS_URL.into(), address.into())
}

/// Takes one request to a model, and brings its answer.
pub async fn pass_on(mut program: TcpStream, opener: Opener) {
    answer(&mut program, &opener).await;
    let _ = timeout(LET_FINISH, copy(&mut program, &mut sink())).await;
}

async fn answer(program: &mut TcpStream, opener: &Opener) {
    let problem = match connect(opener).await {
        Ok(server) => return pass_answer(program, server).await,
        Err(error) if error.kind() == io::ErrorKind::Other => error.to_string(),
        Err(_) => NO_HELPER.into(),
    };
    // Nearly every program that uses models finds the text in here. None of ours has characters
    // that JSON would need in another way.
    let body = format!(
        r#"{{"type":"error","error":{{"type":"api_error","message":"OpenCode Swarm: {problem}"}}}}"#
    );
    let answer = format!(
        "HTTP/1.1 503 Service Unavailable\r\nContent-Type: application/json\r\n\
         Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = program.write_all(answer.as_bytes()).await;
    let _ = program.shutdown().await;
}

async fn connect(opener: &Opener) -> io::Result<Stream> {
    let mut stream = opener.open().await.map_err(|error| match error {
        CantOpen::Busy => io::Error::other("This sandbox is doing too many things at once."),
        CantOpen::Closed => io::ErrorKind::ConnectionReset.into(),
    })?;
    reach(&mut stream, MODELS).await?;
    Ok(stream)
}
