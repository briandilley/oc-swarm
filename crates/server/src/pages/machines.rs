use maud::{Html, html};

use super::{online, page};
use crate::{
    hosts::System,
    identity::SignedIn,
    web::machines::{MachineState, MachineView},
};

fn system(machine: &MachineView) -> &'static str {
    System::ALL
        .into_iter()
        .find(|system| system.key() == machine.system)
        .map_or("", System::label)
}

fn state(state: MachineState) -> Html {
    match state {
        MachineState::Online => online(true),
        MachineState::Draining => html! { span.offline { "Draining, so it takes no new work" } },
        MachineState::Offline => online(false),
    }
}

pub fn list(signed_in: &SignedIn, machines: &[MachineView]) -> Html {
    let body = html! {
        @if machines.is_empty() {
            p { "You don't have access to any machines yet." }
            @if signed_in.administrator {
                p {
                    "Being an administrator doesn't give you access by itself. Open a machine under "
                    a href="/hosts" { "Hosts" } " and add yourself or a group."
                }
            } @else {
                p { "Ask an administrator to add you to one." }
            }
        } @else {
            table {
                thead { tr { th { "Machine" } th { "System" } th { "Status" } } }
                tbody {
                    @for machine in machines {
                        tr {
                            td { a href={ "/machines/" (machine.id) } { (machine.name) } }
                            td { (system(machine)) }
                            td { (state(machine.state)) }
                        }
                    }
                }
            }
        }
    };
    page("Your machines", Some(signed_in), body)
}

pub fn show(signed_in: &SignedIn, machine: &MachineView) -> Html {
    let body = html! {
        dl {
            dt { "Status" } dd { (state(machine.state)) }
            dt { "System" } dd { (system(machine)) }
        }
        p { "You can use this machine. Running work on it isn't possible yet." }
    };
    page(&machine.name, Some(signed_in), body)
}
