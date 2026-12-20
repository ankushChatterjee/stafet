# Human approval of agent actions, and carrying it over Slack, Discord and email

Researched 2026-12-21 by three research agents; written up by agent:lab/orchestrator.

**How far to trust this.** Pages were read through fetch tools that summarise, so check exact wording at the source before relying on it. The orchestrator re-opened a few load-bearing pages (MCP multi round-trip requests, NIST SP 800-63B authenticators, the OpenAI Agents human-in-the-loop page, Slack interaction handling, Claude Code hooks, RFC 9989); the other citations rest on the researchers' reading. Items marked UNVERIFIED could not be confirmed. Statements marked *(judgement)* are our design views, not sourced facts.

## Summary

- Most frameworks match an approval to **one pending or saved tool call by its id**. Two sourced examples go further and bind it to the parameters: MCP's `requestState` guidance and Vercel's optional HMAC.
- Expiry is mostly undocumented. Set your own.
- A chat button or email link should be a **pointer to a signed-in approval page**, not an authority in itself *(judgement)*.
- Never accept "the bot says user X approved" *(judgement)*.

## (a) Approval models in agent frameworks and harnesses

| Product | Wait or resume | Approver can answer | Matched to the action by | Expiry |
|---|---|---|---|---|
| Claude Agent SDK / Claude Code | waits, or defer and resume | allow, edit input, deny with message, "always" rule | `toolUseID` / `requestId`; rules by pattern | prompts do not time out; deferred session swept (30 days by default) |
| OpenAI Agents SDK | save and resume | approve, reject with message, always | call ID; sticky by tool | not documented |
| LangGraph / LangChain | save and resume | resume value; approve, edit, reject, respond | interrupt id, or order | not covered |
| MCP (2026-07-28) | client retries with state | accept, decline, cancel | state bound to principal and parameter digest | short TTL (SHOULD) |
| Agent Client Protocol | waits | allow/reject once/always, cancelled | the pending request | not documented |
| OpenAI Codex | waits | accept, for session, decline, cancel, amend rule | pending item; rules by argv prefix | not described |
| Vercel AI SDK | return and resubmit | approve or deny with reason | `approvalId`; optional HMAC of id, name, input | none found |
| Google ADK | pause and respond | confirmed, plus payload | function call id | not covered |
| Temporal | durable wait | whatever you define | your request id | your timer |
| AutoGen | blocks, or save team state | text reply | none documented | not documented |

**Claude Agent SDK and Claude Code.** A tool call passes hooks, deny rules, ask rules, the permission mode and allow rules before reaching `canUseTool`, so anything approved earlier never reaches the callback; checks that must always run belong in a `PreToolUse` hook (https://code.claude.com/docs/en/agent-sdk/permissions). The callback can stay pending indefinitely; it can allow (optionally with edited input), deny with a message, or return permission updates for "always" (https://code.claude.com/docs/en/agent-sdk/user-input). It receives a tool-use id and request id, and permission prompts do not time out (https://code.claude.com/docs/en/agent-sdk/typescript). "Always" becomes a pattern rule over tool and argument, and the docs call Bash patterns that constrain arguments fragile (https://code.claude.com/docs/en/permissions). In non-interactive mode a `PreToolUse` hook may return `defer`: the turn ends with the pending call's id, name and input; on resume the same call fires the hook again, which allows or denies it. At most one call stays pending, the permission mode is not restored, and there is no timeout beyond the session retention sweep. A timed-out command or HTTP hook does **not** block the call unless `onFailure: "block"` is set (https://code.claude.com/docs/en/hooks).

**OpenAI Agents SDK.** A tool marked `needs_approval` pauses the run with interruptions; the run state is serialised, the decision applied, and the run resumed. Decisions are per call ID; `always_approve`/`always_reject` are sticky per tool, and for shell and apply_patch they can carry across a handoff to another agent. The docs warn that restoring a snapshot authenticates neither it nor the reviewer, that concurrent or replayed resumption must be prevented, and that approval does not give exactly-once execution, so use idempotency keys (https://openai.github.io/openai-agents-python/human_in_the_loop/). The JavaScript guide does not document editing arguments (https://openai.github.io/openai-agents-js/guides/human-in-the-loop/).

**LangGraph and LangChain.** `interrupt()` saves state through a checkpointer and `Command(resume=...)` on the same thread continues. The node **re-runs from its start** on resume, so side effects before the interrupt repeat; several interrupts in one node are matched by call order (https://docs.langchain.com/oss/python/langgraph/interrupts). The LangChain middleware offers approve, edit, reject and respond; batched decisions are positional; `respond` reads to the model as success, so it is wrong for denial (https://docs.langchain.com/oss/python/langchain/human-in-the-loop).

**MCP.** Tool annotations such as `destructiveHint` are only hints and must not be trusted from untrusted servers (https://modelcontextprotocol.io/specification/2025-11-25/schema). There SHOULD be a human able to deny tool calls (https://modelcontextprotocol.io/specification/2025-11-25/server/tools). In URL-mode elicitation, "accept" means only consent to open the URL, and the server must check that the person opening it is the user who triggered it (https://modelcontextprotocol.io/specification/2025-11-25/client/elicitation). The 2026-07-28 revision replaces server-initiated requests: the server returns `input_required` with an opaque `requestState` and the client retries. That state is attacker-controlled and must be integrity-protected where it affects authorisation; it SHOULD carry the principal, a short expiry and a digest of the salient parameters; single use must be enforced server-side (https://modelcontextprotocol.io/specification/2026-07-28/basic/patterns/mrtr). This is the clearest specification of matching and expiry we found.

**Agent Client Protocol.** `session/request_permission` sends a tool call id and options of kind allow_once, allow_always, reject_once or reject_always; the outcome is the selected option or `cancelled`. Expiry and argument matching are not documented (https://agentclientprotocol.com/protocol/tool-calls).

**OpenAI Codex.** The approval policy is `on-request`, `never` or granular (https://learn.chatgpt.com/docs/agent-approvals-security). The app server asks per item and accepts accept, accept for session, decline, cancel, or an exec-policy amendment (https://learn.chatgpt.com/docs/app-server). Remembered approvals are prefix rules over the command's argv, the most restrictive winning (https://learn.chatgpt.com/docs/agent-configuration/rules.md).

**Vercel AI SDK.** The call returns a `tool-approval-request` without waiting; you append a response and call the model again (https://ai-sdk.dev/docs/ai-sdk-core/tools-and-tool-calling). An optional HMAC binds tool name, call id and input, so changed input fails (https://ai-sdk.dev/docs/agents/tool-approvals). The signed payload in ai@7.0.40 carries no expiry, nonce or approver (https://app.unpkg.com/ai@7.0.40/files/src/generate-text/tool-approval-signature.ts).

**Google ADK.** The confirmation reply's id equals the function call id; some session services are unsupported (https://adk.dev/tools-custom/confirmation/).

**Temporal.** A workflow waits durably on a Signal or Update with a timer; signals can be duplicated or arrive late, and the approver should be validated (https://docs.temporal.io/design-patterns/approval). The cookbook accepts a decision only if its request id equals the pending one (https://docs.temporal.io/ai-cookbook/human-in-the-loop-python).

**AutoGen.** `UserProxyAgent` blocks the team, and a blocked run cannot be saved; for asynchronous approval, end the run, save team state and resume (https://microsoft.github.io/autogen/stable/user-guide/agentchat-user-guide/tutorial/human-in-the-loop.html).

HumanLayer is UNVERIFIED (the documentation pages tried returned 404). CrewAI was not covered.

**What this means for leased tasks** *(judgement)*. The designs above that match by call id work because the *same saved call* is replayed. If a different worker picks the task up, its model writes the action again, possibly differently. So an approval must name a stored action (name plus canonical arguments, or their digest), not just a task or a call id.

## (b) Slack and Discord

### Slack

- **Request authenticity.** HMAC-SHA256 with the signing secret over `v0:timestamp:raw body`, compared in constant time; the guide rejects timestamps more than 5 minutes off (https://docs.slack.dev/authentication/verifying-requests-from-slack). That window still allows a second delivery inside it, so deduplicate *(judgement)*.
- **Timing.** Acknowledge within 3 seconds. `response_url` works 5 times in 30 minutes; `trigger_id` lasts 3 seconds, once (https://docs.slack.dev/interactivity/handling-user-interaction). Later edits use `chat.update`, only on the bot's own non-ephemeral messages (https://docs.slack.dev/reference/methods/chat.update).
- **Who pressed.** The payload carries `user`, `team` (null for org-installed apps) and the button value (https://docs.slack.dev/reference/interaction-payloads/block_actions-payload).
- **Limits.** Value up to 2000 characters (https://docs.slack.dev/reference/block-kit/block-elements/button-element). Buttons can carry a confirm dialog (https://docs.slack.dev/reference/block-kit/composition-objects/confirmation-dialog-object), which guards against mis-clicks, not unauthorised users *(judgement)*.
- **Socket Mode** needs no public URL; the connection is authenticated, not each event (https://docs.slack.dev/apis/events-api/using-socket-mode). Your server therefore gets no per-press proof *(judgement)*.
- **Retries.** The Events API retries three times (https://docs.slack.dev/apis/events-api/). Whether button presses are retried is UNVERIFIED.
- **Identity.** `users.info` needs `users:read.email` to return email (https://docs.slack.dev/reference/scopes/users.read.email); the user object flags guests, external users and bots (https://docs.slack.dev/reference/objects/user-object). Sign in with Slack is OpenID Connect with `state` and `nonce` (https://docs.slack.dev/authentication/sign-in-with-slack). Only issuer plus subject is a guaranteed unique identifier, not email (https://openid.net/specs/openid-connect-core-1_0.html).

### Discord

- **Delivery** is either the Gateway or an HTTP interactions endpoint. HTTP requests are signed with Ed25519 and verified with the app's **public** key; return 401 on failure and answer PING with PONG (https://docs.discord.com/developers/interactions/overview). That page gives no timestamp age limit, so enforce one *(judgement)*. Over the Gateway, presses arrive as `INTERACTION_CREATE` (https://docs.discord.com/developers/events/gateway-events).
- **Timing.** Respond within 3 seconds (deferred responses exist); the token lasts 15 minutes. A guild interaction carries `member` with permissions, a DM carries `user` (https://docs.discord.com/developers/interactions/receiving-and-responding). Members carry roles and permissions (https://docs.discord.com/developers/resources/guild).
- **Limits.** `custom_id` is 1 to 100 characters; link buttons send no interaction (https://docs.discord.com/developers/components/reference).
- **Linking accounts** uses the OAuth2 code grant with `state`; `identify` gives the user id (https://docs.discord.com/developers/topics/oauth2). The user object says whether email is verified (https://docs.discord.com/developers/resources/user).

### Both

- **Who can press:** the pages opened do not say. Assume anyone who sees the message can (UNVERIFIED) and authorise on the server.
- **Forged values:** treat `value` and `custom_id` as untrusted lookup keys. An older revision of Discord's docs told apps to validate component data (https://raw.githubusercontent.com/discord/discord-api-docs/1d09e3da359757db749f7e52e58330b8ffdcb802/docs/interactions/Message_Components.md); a community page reports later validation by the API (https://scrapbox.io/discordjs-japan/customId%E3%81%AE%E4%BF%A1%E9%A0%BC%E6%80%A7%E3%81%AB%E8%B5%B7%E5%9B%A0%E3%81%99%E3%82%8B%E3%82%BB%E3%82%AD%E3%83%A5%E3%83%AA%E3%83%86%E3%82%A3%E4%B8%8A%E3%81%AE%E5%95%8F%E9%A1%8C%E3%81%AB%E3%81%A4%E3%81%84%E3%81%A6). No current official guarantee was found (UNVERIFIED).

### How a press can become an approval *(judgement, strongest first)*

1. **Link button** to your approval page; the signed-in user approves there. A compromised bot can mislead but not approve.
2. **Your server is the interactions endpoint** and verifies the platform signature itself. Discord's signature cannot be forged by a relaying bot, because it only has the public key. Slack's secret is symmetric, so only the server may hold it.
3. **Bot holds a delegated per-user token.** A compromised bot can then approve as every linked user. Avoid; if unavoidable, make it approve-only, short-lived, task-bound, revocable and audited. Token exchange can at least keep the acting bot visible (https://www.rfc-editor.org/rfc/rfc8693).

Related standards for approving from a second device: the device grant, whose specification warns of remote phishing (https://www.rfc-editor.org/rfc/rfc8628), and CIBA, which asks a named user on their own device and needs identity-provider support (https://openid.net/specs/openid-client-initiated-backchannel-authentication-core-1_0.html).

## (c) Email approval

**Three patterns.**

- **Approve by link.** Works in any client, but a GET must not act: safe methods are read-only and crawlers fetch links (https://www.rfc-editor.org/rfc/rfc9110.html).
- **Approve by reply.** Needs inbound mail, sender checks and text parsing; auto-replies must be handled (https://www.rfc-editor.org/rfc/rfc3834.html). We consider it the weakest *(judgement)*.
- **Interactive mail.** Outlook Actionable Messages require service registration and, since June 2026, Entra ID tokens (https://learn.microsoft.com/en-us/outlook/actionable-messages/); each action POST carries a Microsoft-signed token naming the user (https://learn.microsoft.com/en-us/outlook/actionable-messages/security-requirements). Gmail AMP requires sender registration and is stripped on forward (https://developers.google.com/workspace/gmail/ampemail/register); Gmail strips cookies, so endpoints rely on tokens in the URL (https://developers.google.com/workspace/gmail/ampemail/authenticating-requests). AMP's adoption and future are UNVERIFIED.

**What real products do.**

- GitHub environments: reviewers approve in the web UI, with optional prevention of self-review (https://docs.github.com/en/actions/reference/workflows-and-actions/deployments-and-environments, https://docs.github.com/en/actions/how-tos/deploy/configure-and-manage-deployments/review-deployments).
- AWS CodePipeline: a notification links to the console, the approver needs IAM permission, and no answer in 7 days fails the action (https://docs.aws.amazon.com/codepipeline/latest/userguide/approvals.html). Each request has a token (https://docs.aws.amazon.com/codepipeline/latest/userguide/approvals-json-format.html); used or expired tokens are rejected (https://docs.aws.amazon.com/codepipeline/latest/APIReference/API_PutApprovalResult.html).
- Power Automate: approvers can respond from the Outlook email, Teams or the action center (https://learn.microsoft.com/en-us/power-automate/get-started-approvals). Answering in email does not update the Teams card (https://learn.microsoft.com/en-us/power-automate/approvals-known-issues).

**Risks.** Mitigations are our recommendations.

| Risk | Evidence | Mitigation |
|---|---|---|
| Scanners follow links and approve or burn tokens | software fetches URLs automatically (https://www.rfc-editor.org/rfc/rfc8058.html); Safe Links can open URLs in the background (https://learn.microsoft.com/en-us/defender-office-365/safe-links-about); one-time links reported consumed (https://thepluginpeople.atlassian.net/wiki/spaces/JEMHC/pages/3856236545/Security+Scanners+consuming+one+time+links) | GET renders only; decide by authenticated POST with CSRF protection |
| Forwarded mail | a plain link survives forwarding (judgement) | the link carries no authority; require login and permission |
| Token leakage | OWASP asks for single-use expiring tokens, `no-referrer`, and no URLs built from the Host header (https://cheatsheetseries.owasp.org/cheatsheets/Forgot_Password_Cheat_Sheet.html) | the same; never log tokens |
| Sender spoofing | SPF checks the envelope sender, not From (https://www.rfc-editor.org/rfc/rfc7208.html); DKIM shows a domain's responsibility, not the person, and signed mail can be replayed (https://www.rfc-editor.org/rfc/rfc6376.html); DMARC requires alignment with the From domain (https://www.rfc-editor.org/rfc/rfc9989.html) | no approval by reply |
| Mailbox takeover | attackers collect mail and add forwarding rules (https://attack.mitre.org/techniques/T1114/) | mail only notifies; authority is the app login |
| Lookalike domains, display names | DMARC does not address them (https://www.rfc-editor.org/rfc/rfc9989.html) | passkeys or SSO bound to your origin |
| Approval fatigue | by analogy, attackers flood MFA prompts until one is accepted (https://attack.mitre.org/techniques/T1621/) | rate-limit and digest; show the exact action; alert on bursts |

NIST says "Email SHALL NOT be used for out-of-band authentication" and gives out-of-band authentication 10 minutes to complete (https://pages.nist.gov/800-63-4/sp800-63b/authenticators/). That rule is about authentication; applying it to approvals is our inference. RFC 8058's one-click unsubscribe shows the POST-not-GET rule (https://www.rfc-editor.org/rfc/rfc8058.html), but its no-login design is wrong for approvals.

## Recommendation

*All of this is judgement, built on the findings above.* It assumes only what was stated: the system sends signed webhooks when a task blocks, and its approve API accepts users only. We have not inspected the system, so some items below may already exist.

**Keep the approve API as it is. Bots notify; people approve on a signed-in page.**

1. **Store an approval request** when a task blocks: id, task, block instance, action name, canonical arguments and their digest, requester, expiry, status, decider.
2. **Put the request id in the webhook.** Bots verify the webhook signature and drop repeats. Bots get no approve permission.
3. **Build one approval page.** GET shows the action as the server stores it, never as the message quoted it. Approve or reject is a POST from a signed-in, permitted user with CSRF protection.
4. **Decide once.** The decision names the request id and digest and is applied atomically; the first wins. Expired, changed or already-decided requests are refused. Expiry uses the server's clock and means "not approved".
5. **Enforce it at execution.** The worker that claims the task next receives the approved arguments and runs exactly those; a different digest needs a new request. Bind to the block instance, not to the worker's lease or attempt, since the executing claim comes after approval. Use idempotency keys for side effects and re-check external state.
6. **Ship Slack, Discord and email as link-only first.** Each message has the summary and a link with no authority in it.
7. **Add in-chat buttons only if the extra click proves to matter.** Then the server, not the bot, receives and verifies the interaction; accounts are linked while signed in (never by matching email); Slack users are keyed on team plus user id; guests, bots and external users are refused; the button value is a random single-use id. Note that this adds a second way to record a user's decision and needs its own security review. Keep high-risk actions on the web page.
8. **No approve-by-reply, no AMP, no bot-held user tokens.** Consider Outlook Actionable Messages only for an Exchange Online customer that accepts Microsoft's token as identity.
9. **Keep "always allow" separate:** an explicit, scoped, revocable rule, never a side effect of one click.

## Open questions

- Are Slack or Discord button presses retried?
- Exactly who can press a given button, and is `value`/`custom_id` tamper-proof against a modified client?
- How is the action behind a blocked task captured today, so that it can be digested?
