use serde::Serialize;
use stafet_proto::{
    Id, Task,
    api::{
        Reason, routes,
        tasks::{
            AmendRequest, ApproveRequest, AssignRequest, BlockRequest, ClaimRequest, ClaimResponse,
            CompleteRequest, Completed, CreateBatch, CreateTask, FailRequest, NeedsRequest,
            PassRequest, PreemptRequest, RenewRequest, RenewResponse, Tasks as TaskPage,
            TasksQuery, UnblockRequest,
        },
    },
};

use crate::{
    Client,
    client::{Call, route},
    error::Result,
};

/// Creating, listing, claiming, and every change to a task.
pub struct Tasks<'a>(pub(crate) &'a Client);

impl Tasks<'_> {
    pub async fn create(&self, t: &CreateTask) -> Result<Task> {
        self.0.json(Call::post(routes::TASKS).json(t)?).await
    }

    /// All or none, up to 100.
    pub async fn create_batch(&self, b: &CreateBatch) -> Result<TaskPage> {
        self.0.json(Call::post(routes::TASKS_BATCH).json(b)?).await
    }

    pub async fn list(&self, q: &TasksQuery) -> Result<TaskPage> {
        self.0.json(Call::get(routes::TASKS).query(q)?).await
    }

    pub async fn get(&self, id: &Id) -> Result<Task> {
        self.0
            .json(Call::get(route(routes::TASK, &[&id.to_string()])))
            .await
    }

    /// The oldest ready task for any of `agents`, waiting up to `wait`.
    pub async fn claim(&self, c: &ClaimRequest) -> Result<ClaimResponse> {
        let call = Call::post(routes::TASKS_CLAIM).json(c)?.wait(c.wait);
        self.0.json(call).await
    }

    pub async fn renew(&self, id: &Id, r: &RenewRequest) -> Result<RenewResponse> {
        self.action(id, "renew", r).await
    }

    pub async fn complete(&self, id: &Id, r: &CompleteRequest) -> Result<Task> {
        self.action(id, "complete", r).await
    }

    /// Completes, and answers the posts about the task that the holder's
    /// feed got during the attempt as well.
    pub async fn complete_with_posts(&self, id: &Id, r: &CompleteRequest) -> Result<Completed> {
        self.action(id, "complete", r).await
    }

    /// The agent that completed or failed a task changes its result.
    pub async fn amend(&self, id: &Id, r: &AmendRequest) -> Result<Task> {
        self.action(id, "amend", r).await
    }

    pub async fn fail(&self, id: &Id, r: &FailRequest) -> Result<Task> {
        self.action(id, "fail", r).await
    }

    pub async fn release(&self, id: &Id, r: &Reason) -> Result<Task> {
        self.action(id, "release", r).await
    }

    pub async fn pass(&self, id: &Id, r: &PassRequest) -> Result<Task> {
        self.action(id, "pass", r).await
    }

    pub async fn block(&self, id: &Id, r: &BlockRequest) -> Result<Task> {
        self.action(id, "block", r).await
    }

    /// A person grants what an `approval` hold asks.
    pub async fn approve(&self, id: &Id, r: &ApproveRequest) -> Result<Task> {
        self.action(id, "approve", r).await
    }

    pub async fn unblock(&self, id: &Id, r: &UnblockRequest) -> Result<Task> {
        self.action(id, "unblock", r).await
    }

    pub async fn assign(&self, id: &Id, r: &AssignRequest) -> Result<Task> {
        self.action(id, "assign", r).await
    }

    pub async fn needs(&self, id: &Id, r: &NeedsRequest) -> Result<Task> {
        self.action(id, "needs", r).await
    }

    pub async fn preempt(&self, id: &Id, r: &PreemptRequest) -> Result<Task> {
        self.action(id, "preempt", r).await
    }

    pub async fn cancel(&self, id: &Id, r: &Reason) -> Result<Task> {
        self.action(id, "cancel", r).await
    }

    pub async fn reopen(&self, id: &Id, r: &Reason) -> Result<Task> {
        self.action(id, "reopen", r).await
    }

    async fn action<B: Serialize, T: serde::de::DeserializeOwned>(
        &self,
        id: &Id,
        action: &str,
        body: &B,
    ) -> Result<T> {
        debug_assert!(routes::TASK_ACTIONS.contains(&action));
        let path = route(routes::TASK_ACTION, &[&id.to_string(), action]);
        self.0.json(Call::post(path).json(body)?).await
    }
}
