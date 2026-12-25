//! Attribution follows the existing bounded history writer, never a second file or
//! a lock on the path to a machine action. Invalid optional metadata is ignored.
use serde::{Deserialize, Serialize};
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Actor {
    pub name: String,
    pub action: String,
}
tokio::task_local! { static ACTOR: Option<Actor>; }
pub(crate) fn current() -> Option<Actor> {
    ACTOR.try_with(Clone::clone).ok().flatten()
}
pub(crate) async fn scope<T>(
    actor: Option<Actor>,
    future: impl std::future::Future<Output = T>,
) -> T {
    ACTOR.scope(actor, future).await
}
pub(crate) fn mark(record: &mut crate::history::Record) {
    if let Some(actor) = current().filter(|actor| match actor.action.as_str() {
        "start" => record.started_at.is_some() && record.outcome.is_empty(),
        "stop" => matches!(record.outcome.as_str(), "stopped" | "cancelled"),
        "cancel" => record.outcome == "cancelled",
        "clear" => record.outcome == "bed_clear",
        _ => false,
    }) {
        let actors = record.who.get_or_insert_with(Vec::new);
        if actors.len() < 4
            && !actors
                .iter()
                .any(|old| old.name == actor.name && old.action == actor.action)
        {
            actors.push(actor);
        }
    }
}
pub(crate) fn deserialize<'de, D: serde::Deserializer<'de>>(
    de: D,
) -> Result<Option<Vec<Actor>>, D::Error> {
    let value = serde_json::Value::deserialize(de)?;
    let Ok(actors) = serde_json::from_value::<Vec<Actor>>(value) else {
        return Ok(None);
    };
    if actors.len() > 4
        || actors.iter().any(|actor| {
            actor.name.is_empty()
                || actor.name.len() > 64
                || !actor
                    .name
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
                || !matches!(actor.action.as_str(), "start" | "stop" | "cancel" | "clear")
        })
    {
        return Ok(None);
    }
    Ok(Some(actors))
}
