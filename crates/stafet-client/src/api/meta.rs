use stafet_proto::api::{meta::WellKnown, routes};

use crate::{Client, client::Call, error::Result};

/// Routes outside `/v1`, open to anyone.
pub struct Meta<'a>(pub(crate) &'a Client);

impl Meta<'_> {
    pub async fn well_known(&self) -> Result<WellKnown> {
        self.0
            .json(Call::get(routes::WELL_KNOWN).root().anonymous())
            .await
    }

    /// The process is up.
    pub async fn healthz(&self) -> Result<()> {
        self.0
            .empty(Call::get(routes::HEALTHZ).root().anonymous())
            .await
    }

    /// The process can reach its database.
    pub async fn readyz(&self) -> Result<()> {
        self.0
            .empty(Call::get(routes::READYZ).root().anonymous())
            .await
    }
}
