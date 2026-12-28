//! Where administrators connect a service that people can sign in through.

use std::collections::HashSet;

use axum::{Json, Router, extract::State, http::StatusCode, routing::get};
use serde::{Deserialize, Serialize};
use swarm_protocol::v1::end_terminals::Which;
use uuid::Uuid;

use super::{
    App, Problem,
    request::{Administrator, Body},
};
use crate::{
    name::Name,
    sign_in_provider::{Certificates, Connected, Removed, Settings, SignInProvider, parse_address},
    terminals::Terminals,
    vault::Secret,
};

/// More than any provider makes.
const LONGEST: usize = 1000;

pub fn router() -> Router<App> {
    Router::new().route(
        "/sign-in-provider",
        get(show).post(connect).patch(change).delete(remove),
    )
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Shown {
    /// The address to enter at the provider.
    returns_to: String,
    provider: Option<Connected>,
}

async fn show(
    State(provider): State<SignInProvider>,
    Administrator(_): Administrator,
) -> Result<Json<Shown>, Problem> {
    Ok(Json(Shown {
        provider: provider.get().await?,
        returns_to: provider.returns_to,
    }))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Entered {
    name: String,
    address: String,
    client_id: String,
    /// Empty or missing to keep the saved one.
    client_secret: Option<Secret>,
    /// Empty if browsers accept the provider's. Missing to keep the saved one.
    certificate: Option<String>,
}

impl Entered {
    fn check(self) -> Result<Settings, Problem> {
        let client_id = self.client_id.trim();
        if client_id.is_empty() {
            return Err(Problem::mistake(
                "Enter the client ID, which the provider shows for the swarm.",
            ));
        }
        let secret = self.client_secret.as_ref().map(|one| one.reveal().trim());
        let secret = secret.filter(|secret| !secret.is_empty());
        for (what, text) in [("client ID", Some(client_id)), ("client secret", secret)] {
            let text = text.unwrap_or_default();
            // What the standard allows.
            if text.len() > LONGEST || !text.bytes().all(|byte| (b' '..=b'~').contains(&byte)) {
                return Err(Problem::mistake(format!(
                    "That isn't a {what}. Copy it again."
                )));
            }
        }
        let certificates = match self.certificate.as_deref().map(str::trim) {
            None => None,
            Some("") => Some(Certificates::default()),
            Some(text) => Some(Certificates::parse(text).map_err(Problem::mistake)?),
        };
        Ok(Settings {
            name: Name::parse(&self.name).map_err(Problem::mistake)?,
            address: parse_address(&self.address).map_err(Problem::mistake)?,
            client_id: client_id.to_owned(),
            secret: secret.map(Secret::new),
            certificates,
        })
    }
}

async fn connect(
    State(provider): State<SignInProvider>,
    Administrator(by): Administrator,
    Body(entered): Body<Entered>,
) -> Result<StatusCode, Problem> {
    let new = entered.check()?;
    let saved = provider.connect(&by, &new).await?;
    saved.or_problem("sign-in provider", new.name.as_str())
}

async fn change(
    State(provider): State<SignInProvider>,
    Administrator(by): Administrator,
    Body(entered): Body<Entered>,
) -> Result<StatusCode, Problem> {
    let new = entered.check()?;
    let saved = provider.change(&by, &new).await?;
    saved.or_problem("sign-in provider", new.name.as_str())
}

#[derive(Deserialize)]
struct Removal {
    /// Who can't sign in any more afterward, as the page showed it.
    losing: HashSet<Uuid>,
}

async fn remove(
    State(provider): State<SignInProvider>,
    State(terminals): State<Terminals>,
    Administrator(by): Administrator,
    Body(removal): Body<Removal>,
) -> Result<StatusCode, Problem> {
    match provider.remove(&by, removal.losing).await? {
        Removed::Done(ended) => {
            for (person, sign_in) in ended {
                terminals.end_later(person, Which::SignIn(sign_in.to_string()));
            }
            Ok(StatusCode::NO_CONTENT)
        }
        Removed::Missing => Err(Problem::NOT_FOUND),
        Removed::Others => Err(Problem::conflict(
            "Meanwhile, this changed for someone. Look again at who couldn't sign in any more.",
        )),
    }
}
