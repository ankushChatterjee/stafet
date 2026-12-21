//! The one schema every policy is checked against.

use std::sync::OnceLock;

use cedar_policy::{EntityId, EntityTypeName, EntityUid, Schema};

/// `Actor` exists because Cedar types an attribute as exactly one entity
/// type, and a task's `author` may be a user, a service account, an agent
/// or a hook. Each actor is `in` the entity it stands for, so
/// `resource.author in Team::"data"` and `resource.author in Hook::"gh"`
/// work, and `resource.author == Actor::"user:ada"` is the exact test.
pub const SCHEMA: &str = r#"
entity Team;
entity User in [Team];
entity Svc in [Team];
entity Hook;
entity Agent in [User, Svc] { owner: Actor };
entity Actor in [User, Svc, Agent, Hook];
entity Channel in [Channel];
entity Task in [Channel] { opener: Actor, author: Actor, origin: Actor };

action take, obey appliesTo {
    principal: [Agent],
    resource: [Task],
};
"#;

/// The schema, parsed once.
pub fn schema() -> &'static Schema {
    static S: OnceLock<Schema> = OnceLock::new();
    S.get_or_init(|| {
        Schema::from_cedarschema_str(SCHEMA)
            .expect("the fixed schema parses")
            .0
    })
}

/// A Cedar entity id, built with Cedar's own escaping: a name is data
/// and never reaches the policy text as anything else.
pub(crate) fn uid(ty: &str, id: &str) -> EntityUid {
    EntityUid::from_type_name_and_id(
        ty.parse::<EntityTypeName>().expect("a fixed type name"),
        EntityId::new(id),
    )
}

pub(crate) fn action(name: &str) -> EntityUid {
    uid("Action", name)
}
