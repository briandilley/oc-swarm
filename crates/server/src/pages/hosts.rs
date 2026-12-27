use maud::{Html, html};
use url::Url;

use super::{alert, moment, name_field, online, page};
use crate::{
    access::{Grant, Holder},
    hosts::{Host, Machine, System},
    identity::SignedIn,
    token::Token,
};

fn status(host: &Host) -> Html {
    html! {
        @if host.online {
            (online(true))
        } @else if host.outdated {
            span.offline { "Needs an update" }
        } @else if !host.joined {
            span.offline { "Not joined yet" }
        } @else {
            (online(false))
        }
    }
}

fn system_field(chosen: System) -> Html {
    html! {
        label {
            "System"
            select name="system" {
                @for system in System::ALL {
                    option value=(system.key()) selected[system == chosen] { (system.label()) }
                }
            }
        }
    }
}

pub fn list(
    signed_in: &SignedIn,
    hosts: &[Host],
    machines: &[Machine],
    name: &str,
    problem: Option<&str>,
) -> Html {
    let body = html! {
        p { "A host is a computer that runs our worker. It offers machines for people to use." }
        @if !hosts.is_empty() {
            table {
                thead { tr { th { "Host" } th { "Status" } th { "Machines" } } }
                tbody {
                    @for host in hosts {
                        @let names: Vec<_> = machines.iter()
                            .filter(|machine| machine.host_id == host.id)
                            .map(|machine| machine.name.as_str())
                            .collect();
                        tr {
                            td { a href={ "/hosts/" (host.id) } { (host.name) } }
                            td { (status(host)) }
                            td { @if names.is_empty() { "None yet" } @else { (names.join(", ")) } }
                        }
                    }
                }
            }
        }
        h2 { "Add a host" }
        (alert(problem))
        form.row method="post" {
            (name_field(name))
            button { "Add host" }
        }
    };
    page("Hosts", Some(signed_in), body)
}

pub fn show(
    signed_in: &SignedIn,
    host: &Host,
    machines: &[Machine],
    problem: Option<&str>,
) -> Html {
    let here = format!("/hosts/{}", host.id);
    let body = html! {
        (alert(problem))
        dl {
            dt { "Status" } dd { (status(host)) }
            @if host.joined {
                dt { "Platform" } dd { (host.platform) }
                dt { "Worker version" } dd { (host.worker_version) }
                @if let (false, Some(at)) = (host.online, host.last_seen_at) {
                    dt { "Last seen" } dd { (moment(at)) }
                }
            }
        }
        @if !host.joined {
            p { "Create a code, then use it on the host to join it to the swarm." }
            form method="post" action={ (here) "/code" } { button { "Create a code" } }
        }

        h2 { "Machines" }
        p { "Machines are what people pick to run their work, such as “Linux containers”." }
        @if !machines.is_empty() {
            table {
                thead { tr { th { "Machine" } th { "System" } } }
                tbody {
                    @for machine in machines {
                        tr {
                            td { a href={ (here) "/machines/" (machine.id) } { (machine.name) } }
                            td { (machine.system.label()) }
                        }
                    }
                }
            }
        }
        form.row method="post" action={ (here) "/machines" } {
            (name_field(""))
            (system_field(System::Linux))
            button { "Add machine" }
        }

        h2 { "Host settings" }
        details {
            summary { "Rename" }
            form.row method="post" action=(here) {
                (name_field(&host.name))
                button { "Rename" }
            }
        }
        @if host.joined {
            details {
                summary { "Join again" }
                p {
                    "Use this if the host was reinstalled or lost its key. The current worker "
                    "stops working once another joins with the new code."
                }
                form method="post" action={ (here) "/code" } {
                    button.quiet { "Create a new code" }
                }
            }
        }
        details {
            summary { "Remove" }
            p { "This disconnects the host and removes its machines for everyone." }
            form method="post" action={ (here) "/remove" } {
                button.quiet { "Remove " (host.name) }
            }
        }
    };
    page(&host.name, Some(signed_in), body)
}

pub fn machine(
    signed_in: &SignedIn,
    host: &Host,
    machine: &Machine,
    grants: &[Grant],
    others: &[Grant],
    problem: Option<&str>,
) -> Html {
    let here = format!("/hosts/{}/machines/{}", host.id, machine.id);
    let label = |grant: &Grant| match grant.holder {
        Holder::Person(_) => grant.name.clone(),
        Holder::Group(_) => format!("Group {}", grant.name),
    };
    let body = html! {
        (alert(problem))
        dl {
            dt { "Host" } dd { a href={ "/hosts/" (host.id) } { (host.name) } }
            dt { "Status" } dd { (status(host)) }
            dt { "System" } dd { (machine.system.label()) }
        }

        h2 { "Who can use it" }
        @if grants.is_empty() {
            p { "Nobody yet." }
        } @else {
            table {
                tbody {
                    @for grant in grants {
                        tr {
                            td { (label(grant)) }
                            td.action {
                                form method="post" action={ (here) "/access" } {
                                    input type="hidden" name="holder" value=(grant.holder.key());
                                    input type="hidden" name="granted" value="false";
                                    button.quiet aria-label={ "Remove " (label(grant)) } { "Remove" }
                                }
                            }
                        }
                    }
                }
            }
        }
        @if !others.is_empty() {
            form.row method="post" action={ (here) "/access" } {
                input type="hidden" name="granted" value="true";
                label {
                    "Person or group"
                    select name="holder" {
                        @for other in others {
                            option value=(other.holder.key()) { (label(other)) }
                        }
                    }
                }
                button { "Give access" }
            }
        }

        h2 { "Settings" }
        details {
            summary { "Name and system" }
            form.row method="post" action=(here) {
                (name_field(&machine.name))
                (system_field(machine.system))
                button { "Save" }
            }
        }
        details {
            summary { "Remove" }
            p { "Nobody will be able to use this machine." }
            form method="post" action={ (here) "/remove" } {
                button.quiet { "Remove " (machine.name) }
            }
        }
    };
    page(&machine.name, Some(signed_in), body)
}

pub fn code(signed_in: &SignedIn, host: &Host, code: &Token, server: &Url) -> Html {
    let server = server.as_str().trim_end_matches('/');
    let body = html! {
        p { "On the host, run this command and enter the code when it asks:" }
        pre { "swarm-worker join " (server) }
        pre { (code.reveal()) }
        p { "The code works once, for one hour. This page is the only place it appears." }
        p { a href={ "/hosts/" (host.id) } { "Back to " (host.name) } }
    };
    page(&format!("Code for {}", host.name), Some(signed_in), body)
}
