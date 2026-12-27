//! The HTML people see. Maud escapes every value.

pub mod hosts;

use axum::http::StatusCode;
use maud::{DOCTYPE, Html, html};
use time::{OffsetDateTime, format_description::well_known::Rfc3339, macros::format_description};

use crate::{
    audit::{self, Event},
    identity::{SignInSummary, SignedIn},
    password,
};

fn page(title: &str, signed_in: Option<&SignedIn>, body: Html) -> Html {
    html! {
        (DOCTYPE)
        html lang="en" {
            head {
                meta charset="utf-8";
                meta name="viewport" content="width=device-width, initial-scale=1";
                meta name="color-scheme" content="light dark";
                title { (title) " · OpenCode Swarm" }
                link rel="stylesheet" href="/style.css";
            }
            body {
                header {
                    a.brand href="/" { "OpenCode Swarm" }
                    @if let Some(signed_in) = signed_in {
                        nav {
                            a href="/sign-ins" { "Sign-ins" }
                            @if signed_in.administrator {
                                a href="/hosts" { "Hosts" }
                                a href="/audit" { "Audit log" }
                            }
                        }
                        form.account method="post" action="/sign-out" {
                            span { (signed_in.username) }
                            button.quiet { "Sign out" }
                        }
                    }
                }
                main.narrow[signed_in.is_none()] {
                    h1 { (title) }
                    (body)
                }
            }
        }
    }
}

fn moment(at: OffsetDateTime) -> Html {
    let short = format_description!("[year]-[month]-[day] [hour]:[minute] UTC");
    html! {
        time datetime=(at.format(&Rfc3339).unwrap_or_default()) {
            (at.format(short).unwrap_or_default())
        }
    }
}

fn alert(problem: Option<&str>) -> Html {
    html! {
        @if let Some(problem) = problem {
            p.alert role="alert" { (problem) }
        }
    }
}

pub fn problem(status: StatusCode) -> Html {
    let (title, text) = match status {
        StatusCode::NOT_FOUND => ("Page not found", "Check the address and try again."),
        StatusCode::FORBIDDEN => ("Not allowed", "You don't have access to this."),
        _ => (
            "Something went wrong",
            "The server can't do that right now. Try again shortly.",
        ),
    };
    page(
        title,
        None,
        html! { p { (text) } p { a href="/" { "Go to the start page" } } },
    )
}

pub fn needs_https() -> Html {
    let body = html! {
        p { "Without HTTPS, this server can only be used from the computer it runs on." }
        p { "To use it from elsewhere, ask its administrator to set up HTTPS." }
    };
    page("This address isn't secure", None, body)
}

pub fn home(signed_in: &SignedIn) -> Html {
    page(
        &format!("Hello, {}", signed_in.username),
        Some(signed_in),
        html! {
            @if signed_in.administrator {
                p { a href="/hosts" { "Manage hosts and their machines" } }
            } @else {
                p { "You don't have access to any machines yet." }
            }
        },
    )
}

pub fn setup(username: &str, problem: Option<&str>) -> Html {
    let body = html! {
        p { "Choose how you'll sign in. You'll be this server's first administrator." }
        (alert(problem))
        form.stack method="post" {
            label {
                "Username"
                input name="username" value=(username) required maxlength="32"
                    autocomplete="username" autocapitalize="none" spellcheck="false" autofocus;
            }
            label {
                "Password"
                input name="password" type="password" required minlength=(password::MIN_CHARACTERS)
                    autocomplete="new-password";
                small { "At least " (password::MIN_CHARACTERS) " characters" }
            }
            label {
                "Repeat password"
                input name="repeated" type="password" required autocomplete="new-password";
            }
            button { "Create administrator" }
        }
    };
    page("Set up this server", None, body)
}

pub fn setup_link_invalid() -> Html {
    let body = html! {
        p { "Each link works once, for one hour." }
        p {
            "If this server isn't set up yet, restart it to print a new link. Otherwise, "
            a href="/sign-in" { "sign in" } "."
        }
    };
    page("This setup link doesn't work", None, body)
}

pub fn not_set_up() -> Html {
    let body = html! {
        p { "Open the setup link that the server printed in its log when it started." }
    };
    page("This server isn't set up yet", None, body)
}

pub fn sign_in(username: &str, problem: Option<&str>) -> Html {
    let body = html! {
        (alert(problem))
        form.stack method="post" {
            label {
                "Username"
                input name="username" value=(username) required
                    autocomplete="username" autocapitalize="none" spellcheck="false" autofocus;
            }
            label {
                "Password"
                input name="password" type="password" required autocomplete="current-password";
            }
            button { "Sign in" }
        }
    };
    page("Sign in", None, body)
}

pub fn sign_ins(signed_in: &SignedIn, all: &[SignInSummary]) -> Html {
    let body = html! {
        p { "These browsers are signed in as you. Sign out any you don't recognize." }
        table {
            thead { tr { th { "Browser" } th { "Signed in" } th { "Last used" } th {} } }
            tbody {
                @for one in all {
                    tr {
                        td { (browser(&one.user_agent)) }
                        td { (moment(one.created_at)) }
                        td { (moment(one.last_used_at)) }
                        td.action {
                            @if one.id == signed_in.id {
                                "This browser"
                            } @else {
                                form method="post" action={ "/sign-ins/" (one.id) "/end" } {
                                    button.quiet { "Sign out" }
                                }
                            }
                        }
                    }
                }
            }
        }
    };
    page("Where you're signed in", Some(signed_in), body)
}

pub fn audit(signed_in: &SignedIn, events: &[Event]) -> Html {
    let body = html! {
        table {
            thead { tr { th { "Time" } th { "Who" } th { "What" } th { "About" } th { "Details" } } }
            tbody {
                @for event in events {
                    tr {
                        td { (moment(event.at)) }
                        td { (event.actor.as_deref().unwrap_or("Not signed in")) }
                        td { (event.label()) }
                        td { (event.subject.as_deref().unwrap_or("")) }
                        td { (event.detail) }
                    }
                }
            }
        }
        @if events.len() as i64 == audit::PAGE_SIZE && let Some(last) = events.last() {
            p { a href={ "/audit?before=" (last.id) } { "Older events" } }
        }
    };
    page("Audit log", Some(signed_in), body)
}

/// Turns a browser's long self-description into something like "Firefox on macOS".
fn browser(user_agent: &str) -> String {
    let find = |names: &[(&str, &'static str)]| {
        names
            .iter()
            .find(|(mark, _)| user_agent.contains(mark))
            .map(|(_, name)| *name)
    };
    // Order matters: Edge also claims to be Chrome, and Chrome to be Safari.
    let browser = find(&[
        ("Edg", "Edge"),
        ("Firefox/", "Firefox"),
        ("Chrome/", "Chrome"),
        ("Safari/", "Safari"),
    ]);
    let system = find(&[
        ("iPhone", "iPhone"),
        ("iPad", "iPad"),
        ("Android", "Android"),
        ("Mac OS X", "macOS"),
        ("Windows", "Windows"),
        ("Linux", "Linux"),
    ]);
    match (browser, system) {
        (Some(browser), Some(system)) => format!("{browser} on {system}"),
        (Some(name), None) | (None, Some(name)) => name.into(),
        (None, None) => "Unknown browser".into(),
    }
}
