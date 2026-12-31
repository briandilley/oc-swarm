use std::borrow::Cow;

use axum::{
    Json,
    http::StatusCode,
    response::{IntoResponse, Response},
};
use url::Url;

use crate::hosts::Saved;

/// Why a request failed, in words to show the person who made it.
pub struct Problem {
    status: StatusCode,
    text: Cow<'static, str>,
    /// Where they can do something about it, if there is such a place.
    link: Option<String>,
}

impl Problem {
    /// Also used for things the person may not know about.
    pub const NOT_FOUND: Self = Self::new(StatusCode::NOT_FOUND, "This doesn't exist.");
    pub const SIGN_IN: Self = Self::new(StatusCode::UNAUTHORIZED, "Sign in first.");
    pub const NOT_ALLOWED: Self =
        Self::new(StatusCode::FORBIDDEN, "Only administrators can do this.");
    pub const MAY_NOT_ADD_MODELS: Self = Self::new(
        StatusCode::FORBIDDEN,
        "Ask an administrator to let you add model servers.",
    );
    pub const OTHER_SITE: Self = Self::new(
        StatusCode::FORBIDDEN,
        "This request came from another site.",
    );
    /// The plugin has the person do that when it gets this status.
    pub const APPROVE_FOR_GITHUB: Self = Self::new(
        StatusCode::FORBIDDEN,
        "Approve this device again to use your GitHub accounts here, or do this on the web page.",
    );
    pub const APPROVE_FOR_REPOSITORIES: Self = Self::new(
        StatusCode::FORBIDDEN,
        "Approve this device again to see your repositories here, or choose one on the web page.",
    );
    /// Someone entered the swarm's own address as that of a model server.
    pub const IS_THE_SWARM: Self = Self::new(
        StatusCode::LOOP_DETECTED,
        "This is the swarm itself, and not a model server.",
    );
    pub const NEEDS_HTTPS: Self = Self::new(
        StatusCode::MISDIRECTED_REQUEST,
        "Without HTTPS, this server can only be used from the computer it runs on.",
    );

    pub const fn new(status: StatusCode, text: &'static str) -> Self {
        Self {
            status,
            text: Cow::Borrowed(text),
            link: None,
        }
    }

    /// Someone uses the swarm at the name that previews have.
    pub fn only_at(swarm: &Url) -> Self {
        Self {
            status: StatusCode::FORBIDDEN,
            text: format!("Open the swarm at {swarm} instead. This name is only for previews.")
                .into(),
            link: None,
        }
    }

    /// Something is in the way right now.
    pub fn conflict(text: impl Into<Cow<'static, str>>) -> Self {
        Self {
            status: StatusCode::CONFLICT,
            text: text.into(),
            link: None,
        }
    }

    /// Something behind the server doesn't answer. It may later.
    pub fn unreachable(text: String) -> Self {
        Self {
            status: StatusCode::BAD_GATEWAY,
            text: text.into(),
            link: None,
        }
    }

    /// Something the person can fix in what they entered.
    pub fn mistake(text: impl Into<Cow<'static, str>>) -> Self {
        Self {
            status: StatusCode::UNPROCESSABLE_ENTITY,
            text: text.into(),
            link: None,
        }
    }

    pub fn with_link(self, link: Option<String>) -> Self {
        Self { link, ..self }
    }

    pub fn status(&self) -> StatusCode {
        self.status
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn name_taken(kind: &str, name: &str) -> Self {
        Self::mistake(format!("There is already a {kind} called {name}."))
    }
}

impl IntoResponse for Problem {
    fn into_response(self) -> Response {
        let mut body = serde_json::json!({ "error": self.text });
        if let Some(link) = self.link {
            body["link"] = link.into();
        }
        (self.status, Json(body)).into_response()
    }
}

/// Anything unexpected. The details go to the log and not to the person.
impl<E: Into<anyhow::Error>> From<E> for Problem {
    fn from(error: E) -> Self {
        tracing::error!(error = format!("{:#}", error.into()), "request failed");
        Self::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "The server can't do that right now. Try again shortly.",
        )
    }
}

impl Saved {
    pub fn or_problem(self, kind: &str, name: &str) -> Result<StatusCode, Problem> {
        match self {
            Self::Done => Ok(StatusCode::NO_CONTENT),
            Self::Missing => Err(Problem::NOT_FOUND),
            Self::Refused(reason) => Err(Problem::mistake(reason)),
            Self::NameTaken => Err(Problem::name_taken(kind, name)),
        }
    }
}
