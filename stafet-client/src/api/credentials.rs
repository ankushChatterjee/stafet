use stafet_proto::api::{
    credentials::{CredentialUses, Recorded, ReportUses, UsesQuery},
    routes,
};

use crate::{Client, client::Call, error::Result};

/// The audit of credential use. The board holds no credential; a runner
/// reports what its proxy did, and managers read it.
pub struct Credentials<'a>(pub(crate) &'a Client);

impl Credentials<'_> {
    /// The runner's report, for the account whose session ran the uses.
    pub async fn report(&self, r: &ReportUses) -> Result<Recorded> {
        self.0
            .json(Call::post(routes::CREDENTIAL_USES).json(r)?)
            .await
    }

    pub async fn uses(&self, q: &UsesQuery) -> Result<CredentialUses> {
        self.0
            .json(Call::get(routes::CREDENTIAL_USES).query(q)?)
            .await
    }
}
