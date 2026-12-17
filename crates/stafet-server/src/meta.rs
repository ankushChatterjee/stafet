//! `GET /.well-known/stafet`: where the server is and how to sign in.

use axum::{Json, Router, extract::State, routing::get};
use stafet_kernel::{Ctx, Feature, Migration};
use stafet_proto::{PROTOCOL_VERSION, api::meta::WellKnown};

pub(crate) struct Meta;

impl Feature for Meta {
    fn name(&self) -> &'static str {
        "meta"
    }

    fn migrations(&self) -> &'static [Migration] {
        &[]
    }

    fn routes(&self) -> Router<Ctx> {
        Router::new()
    }

    fn root_routes(&self) -> Router<Ctx> {
        Router::new().route("/.well-known/stafet", get(well_known))
    }
}

async fn well_known(State(ctx): State<Ctx>) -> Json<WellKnown> {
    Json(WellKnown {
        url: ctx.config().public_url.clone(),
        version: env!("CARGO_PKG_VERSION").to_owned(),
        protocol: PROTOCOL_VERSION.to_owned(),
        login: crate::identity::login_methods(ctx.config()).await,
    })
}
