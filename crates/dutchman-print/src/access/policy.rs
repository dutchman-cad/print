use super::Role;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Requirement {
    Read,
    Queue,
    Operate,
    Stop,
    Confirmation,
    Slicer,
}
/// Exhaustive route policy. HEAD uses the GET policy. Unknown routes fail closed.
pub const ROUTES: &[(&str, &str, Requirement)] = &[
    ("POST", "/api/v1/inspect", Requirement::Queue),
    ("GET", "/api/v1/projects", Requirement::Read),
    ("POST", "/api/v1/projects", Requirement::Queue),
    ("POST", "/api/v1/projects/check", Requirement::Queue),
    ("GET", "/api/v1/projects/{id}", Requirement::Read),
    ("DELETE", "/api/v1/projects/{id}", Requirement::Queue),
    ("POST", "/api/v1/projects/{id}/queue", Requirement::Queue),
    (
        "POST",
        "/api/v1/projects/{id}/parts/{part}/mark",
        Requirement::Queue,
    ),
    ("GET", "/api/v1/folders", Requirement::Read),
    ("GET", "/api/v1/queue/plan", Requirement::Read),
    ("GET", "/api/v1/care", Requirement::Read),
    ("POST", "/api/v1/care", Requirement::Queue),
    ("DELETE", "/api/v1/care/{id}", Requirement::Queue),
    ("POST", "/api/v1/care/{id}/done", Requirement::Queue),
    ("GET", "/api/v1/care/log", Requirement::Read),
    ("GET", "/api/v1/care/suggest", Requirement::Read),
    ("GET", "/api/v1/printers/{id}/camera", Requirement::Read),
    ("GET", "/metrics", Requirement::Read),
    ("GET", "/api/v1/statistics", Requirement::Read),
    ("GET", "/api/v1/spools", Requirement::Read),
    ("POST", "/api/v1/spools", Requirement::Queue),
    ("POST", "/api/v1/spools/{id}/set", Requirement::Queue),
    ("POST", "/api/v1/spools/{id}/load", Requirement::Queue),
    ("POST", "/api/v1/spools/unload", Requirement::Queue),
    ("DELETE", "/api/v1/spools/{id}", Requirement::Queue),
    ("GET", "/api/v1/results", Requirement::Read),
    ("GET", "/api/v1/results/summary", Requirement::Read),
    ("GET", "/api/v1/results/{job}", Requirement::Read),
    ("POST", "/api/v1/results/{job}", Requirement::Queue),
    ("POST", "/api/v1/history/{id}/again", Requirement::Queue),
    ("GET", "/healthz", Requirement::Read),
    ("GET", "/", Requirement::Read),
    ("GET", "/farm", Requirement::Read),
    ("GET", "/farm.js", Requirement::Read),
    ("GET", "/farm.css", Requirement::Read),
    ("GET", "/api/v1/printers", Requirement::Read),
    ("GET", "/api/v1/printers/{id}/check", Requirement::Read),
    ("GET", "/api/v1/history", Requirement::Read),
    ("GET", "/api/v1/history/summary", Requirement::Read),
    ("GET", "/api/v1/jobs", Requirement::Read),
    ("POST", "/api/v1/jobs", Requirement::Queue),
    ("GET", "/api/v1/jobs/{id}", Requirement::Read),
    ("GET", "/api/v1/jobs/{id}/preview.png", Requirement::Read),
    ("POST", "/api/v1/jobs/{id}/start", Requirement::Operate),
    ("POST", "/api/v1/jobs/{id}/cancel", Requirement::Stop),
    ("POST", "/api/v1/printers/{id}/stop", Requirement::Stop),
    ("POST", "/api/v1/printers/{id}/pause", Requirement::Operate),
    ("POST", "/api/v1/printers/{id}/resume", Requirement::Operate),
    ("POST", "/api/v1/printers/{id}/clear", Requirement::Operate),
    ("POST", "/api/v1/confirmations", Requirement::Confirmation),
    ("GET", "/api/v1/queue", Requirement::Read),
    ("POST", "/api/v1/queue", Requirement::Queue),
    ("GET", "/api/v1/queue/proposals", Requirement::Read),
    ("DELETE", "/api/v1/queue/{id}", Requirement::Queue),
    ("POST", "/api/v1/queue/{id}/move", Requirement::Queue),
    (
        "POST",
        "/api/v1/queue/{id}/confirmations",
        Requirement::Operate,
    ),
    ("POST", "/api/v1/queue/{id}/dispatch", Requirement::Operate),
    ("GET", "/slicer/api/version", Requirement::Slicer),
    ("POST", "/slicer/api/files/local", Requirement::Slicer),
];
pub fn allows(role: Role, requirement: Requirement, view_may_stop: bool) -> bool {
    match requirement {
        Requirement::Read => true,
        Requirement::Queue => role != Role::View,
        Requirement::Operate => role == Role::Operate,
        Requirement::Stop => role != Role::View || view_may_stop,
        Requirement::Confirmation => role != Role::View || view_may_stop, // Check the requested action separately, before issuing a challenge.
        Requirement::Slicer => false, // Only a printer key opens these routes.
    }
}
pub fn route(method: &str, path: &str) -> Option<Requirement> {
    let method = if method == "HEAD" { "GET" } else { method };
    ROUTES
        .iter()
        .find(|(m, pattern, _)| {
            *m == method && {
                let mut actual = path.split('/');
                let matches = pattern.split('/').all(|part| {
                    actual.next().is_some_and(|value| {
                        !value.is_empty() && part.starts_with('{') && part.ends_with('}')
                            || value == part
                    })
                });
                matches && actual.next().is_none()
            }
        })
        .map(|(_, _, rule)| *rule)
}
