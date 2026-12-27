use maud::{Html, html};
use url::Url;

use super::{alert, moment, name_field, page};
use crate::{
    identity::SignedIn,
    people::{Group, Person},
    token::Token,
};

fn status(person: &Person) -> &'static str {
    match (person.active, person.link_expires_at) {
        (true, _) => "Can sign in",
        (false, Some(_)) => "Hasn't used their link yet",
        (false, None) => "Needs a link",
    }
}

fn group_links(groups: &[Group]) -> Html {
    html! {
        @for (n, group) in groups.iter().enumerate() {
            @if n > 0 { ", " }
            a href={ "/groups/" (group.id) } { (group.name) }
        }
    }
}

pub fn list(
    signed_in: &SignedIn,
    people: &[Person],
    groups: &[Group],
    problem: Option<&str>,
) -> Html {
    let body = html! {
        (alert(problem))
        table {
            thead { tr { th { "Username" } th { "Status" } th { "Role" } } }
            tbody {
                @for person in people {
                    tr {
                        td { a href={ "/people/" (person.id) } { (person.username) } }
                        td { (status(person)) }
                        td { @if person.administrator { "Administrator" } }
                    }
                }
            }
        }
        form.row method="post" {
            label {
                "Username"
                input name="username" required maxlength="32" autocomplete="off"
                    autocapitalize="none" spellcheck="false";
            }
            button { "Add person" }
        }

        h2 { "Groups" }
        p { "Give a group access to a machine, and everyone in it can use it." }
        @if !groups.is_empty() {
            table {
                thead { tr { th { "Group" } th { "Members" } } }
                tbody {
                    @for group in groups {
                        tr {
                            td { a href={ "/groups/" (group.id) } { (group.name) } }
                            td {
                                @if group.members.is_empty() { "Nobody yet" }
                                @else { (group.members.join(", ")) }
                            }
                        }
                    }
                }
            }
        }
        form.row method="post" action="/groups" {
            (name_field(""))
            button { "Add group" }
        }
    };
    page("People", Some(signed_in), body)
}

pub fn show(
    signed_in: &SignedIn,
    person: &Person,
    groups: &[Group],
    problem: Option<&str>,
) -> Html {
    let here = format!("/people/{}", person.id);
    let body = html! {
        (alert(problem))
        dl {
            dt { "Status" } dd { (status(person)) }
            dt { "Role" }
            dd { @if person.administrator { "Administrator" } @else { "User" } }
            dt { "Groups" }
            dd { @if groups.is_empty() { "None" } @else { (group_links(groups)) } }
        }

        h2 { "Sign-in link" }
        @if let Some(at) = person.link_expires_at {
            p { "A link is waiting to be used. It expires " (moment(at)) "." }
        } @else if person.active {
            p { "Create one if they forgot their password. The current password works until they use it." }
        } @else {
            p { "They need a link to choose a password and sign in." }
        }
        div.row {
            form method="post" action={ (here) "/link" } {
                button.quiet[person.active || person.link_expires_at.is_some()] {
                    @if person.link_expires_at.is_some() { "Replace link" } @else { "Create a link" }
                }
            }
            @if person.link_expires_at.is_some() {
                form method="post" action={ (here) "/link/cancel" } {
                    button.quiet { "Cancel link" }
                }
            }
        }

        h2 { "Settings" }
        details {
            summary { "Administrator role" }
            p {
                "Administrators manage people, hosts and machines, and can read the audit log. "
                "The role doesn't let them use a machine."
            }
            form method="post" action={ (here) "/administrator" } {
                input type="hidden" name="administrator" value=(!person.administrator);
                button.quiet {
                    @if person.administrator { "Take the administrator role away" }
                    @else { "Make " (person.username) " an administrator" }
                }
            }
        }
        details {
            summary { "Remove" }
            p { "This signs them out everywhere and removes their access." }
            form method="post" action={ (here) "/remove" } {
                button.quiet { "Remove " (person.username) }
            }
        }
    };
    page(&person.username, Some(signed_in), body)
}

pub fn link(signed_in: &SignedIn, person: &Person, link: &Token, server: &Url) -> Html {
    let body = html! {
        p { "Send this link to " (person.username) " privately. Anyone who has it can sign in as them." }
        pre { (server) "setup/" (link.reveal()) }
        p { "It works once, for three days. This page is the only place it appears." }
        p { a href={ "/people/" (person.id) } { "Back to " (person.username) } }
    };
    page(
        &format!("Link for {}", person.username),
        Some(signed_in),
        body,
    )
}

pub fn group(
    signed_in: &SignedIn,
    group: &Group,
    everyone: &[Person],
    problem: Option<&str>,
) -> Html {
    let here = format!("/groups/{}", group.id);
    let others: Vec<_> = everyone
        .iter()
        .filter(|person| !group.members.contains(&person.username))
        .collect();
    let body = html! {
        (alert(problem))
        h2 { "Members" }
        @if group.members.is_empty() {
            p { "Nobody yet." }
        } @else {
            table {
                tbody {
                    @for member in &group.members {
                        tr {
                            td { (member) }
                            td.action {
                                form method="post" action={ (here) "/members" } {
                                    input type="hidden" name="username" value=(member);
                                    input type="hidden" name="member" value="false";
                                    button.quiet aria-label={ "Remove " (member) } { "Remove" }
                                }
                            }
                        }
                    }
                }
            }
        }
        @if !others.is_empty() {
            form.row method="post" action={ (here) "/members" } {
                input type="hidden" name="member" value="true";
                label {
                    "Person"
                    select name="username" {
                        @for person in others { option { (person.username) } }
                    }
                }
                button { "Add to group" }
            }
        }

        h2 { "Settings" }
        details {
            summary { "Rename" }
            form.row method="post" action=(here) {
                (name_field(&group.name))
                button { "Rename" }
            }
        }
        details {
            summary { "Remove" }
            p { "Members lose any access they only have through this group." }
            form method="post" action={ (here) "/remove" } {
                button.quiet { "Remove " (group.name) }
            }
        }
    };
    page(&group.name, Some(signed_in), body)
}
