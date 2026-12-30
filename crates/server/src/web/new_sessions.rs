//! How someone's new sessions work, unless they choose something else when they start one.

use axum::{Extension, Json, Router, extract::State, routing::get};
use serde::Serialize;

use super::{
    App, Problem,
    request::{Body, FromDevice},
    sessions::{HowToWork, Unread},
};
use crate::{access::Access, devices::Devices, identity::SignedIn, without_asking::Warning};

pub fn router() -> Router<App> {
    Router::new().route("/new-sessions", get(show).post(change))
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NewSessions {
    without_asking: bool,
    /// What the person still has to read before their agents can work like this on all their machines.
    unread: Vec<Warning>,
    /// Whether this browser or device can turn it on. A device from before has to be approved again.
    may_turn_on: bool,
}

/// It stays after the device is signed out, so the person has to know that it can do that.
async fn may_turn_on(
    devices: &Devices,
    by: &SignedIn,
    device: Option<Extension<FromDevice>>,
) -> sqlx::Result<bool> {
    match device {
        Some(_) => devices.may_change_new_sessions(by).await,
        None => Ok(true),
    }
}

pub async fn show(
    State(access): State<Access>,
    State(devices): State<Devices>,
    by: SignedIn,
    device: Option<Extension<FromDevice>>,
) -> Result<Json<NewSessions>, Problem> {
    let (without_asking, unread) = access.new_sessions(by.user_id).await?;
    Ok(Json(NewSessions {
        without_asking,
        unread,
        may_turn_on: may_turn_on(&devices, &by, device).await?,
    }))
}

pub async fn change(
    State(access): State<Access>,
    State(devices): State<Devices>,
    by: SignedIn,
    device: Option<Extension<FromDevice>>,
    Body(how): Body<HowToWork>,
) -> Result<Json<Unread>, Problem> {
    let on = how.without_asking;
    if on && !may_turn_on(&devices, &by, device).await? {
        return Err(Problem::conflict(
            "Approve this device again to change this here, or change it on the web page.",
        ));
    }
    let unread = access.change_new_sessions(&by, on, &how.read).await?;
    Ok(Json(Unread { unread }))
}
