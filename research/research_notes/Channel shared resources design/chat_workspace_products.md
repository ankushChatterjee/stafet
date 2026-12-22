# Per-channel / per-project shared resources in human-collaboration products (state as of Dec 2026)

Coverage note: researched with ~20 search/fetch calls. Slack, Teams, Claude Projects, ChatGPT Projects, Notion and Basecamp are covered from vendor docs or search snippets. Linear, Discord, Google Chat and GitHub are thinner (search snippets only; some official pages returned 404/403). GitHub and Glean were NOT researched (see Gaps). No Reddit/HN complaint threads were found on resource rot; complaints below are mostly vendor-adjacent or forum posts.

## 1. Slack: how resources attach to a channel (tabs, bookmarks/folders, pins, canvases, lists, workflows)

### Takeaway
Slack's current model is a single list of "tabs" in the channel header: Messages is fixed; everything else (canvas, list, workflow, pinned-messages tab, link/file folders) is a user-added tab. Hard caps are 15 tabs and 100 items/folders. By default anyone, guests included, can edit; Channel Managers can lock it, except folder contents.

### Cited Findings
- Every channel/DM starts with a Messages tab; other tabs appear automatically as files are shared, workflows created or messages pinned. Up to 15 tabs. Each channel allows up to 100 items or folders. — [Slack Help: tabs](https://slack.com/help/articles/32562841868307)
- Tab types: canvases, lists, workflows, Pins (pinned messages), and links/files organised in folders. — [Slack Help: tabs](https://slack.com/help/articles/32562841868307)
- Default permission: all members AND guests can add, remove and reorder tabs. Channel Managers can restrict this to themselves (channel name > Settings > "Choose who can add, remove and reorder tabs"). Exception: anyone in the conversation can add/remove folder content and rename/delete folders even when tab editing is restricted. Available on all plans. — [Slack Help: tabs](https://slack.com/help/articles/32562841868307)
- Add flows (all via the "+" in the conversation header): Canvas/List = pick or create, Insert, review permissions, Share. Workflow = pick/create, Add, review permissions, Save. Folder = name, Create. Link = URL, optional display name + emoji, choose folder, Add. File = open folder, +, File. Pin = hover message > "Pin to channel" (under "Organise" on paid plans). Drag-and-drop of files/links into a folder, and dragging a canvas/list to the header, are shortcuts. Tabs can be hidden/reordered via "Edit tabs". — [Slack Help: tabs](https://slack.com/help/articles/32562841868307)
- Adding a canvas as a tab prompts a "review access permissions" step; canvas access is governed by the canvas's own sharing, not by the tab-edit restriction. — [Slack Help: tabs](https://slack.com/help/articles/32562841868307); [search summary of Slack help](https://slack.com/help/articles/21290478840979-Feature-change-notice--Channel-canvases)
- A canvas tab can be set to "Show canvas by default": it opens the first time someone visits the channel and whenever new content is added. This is the newcomer-discovery mechanism. — [Slack Help: channel canvases](https://slack.com/help/articles/21290478840979-Feature-change-notice--Channel-canvases)
- API: `bookmarks.add` types are `link` or `local_folder`; max 100 bookmarks per conversation; each folder consumes one of the 15 tabs; title max 256 chars, link max 2048; errors `too_many_bookmarks`, `too_many_tabs`, `permission_denied` (also when channel restricts tab management); apps can only add links (not nested folders) into folders; the app must be a channel member; scope `bookmarks:write`. — [Slack API: bookmarks.add](https://docs.slack.dev/reference/methods/bookmarks.add)
- Pin limit of 100 per channel is claimed only by a third-party blog, not verified in Slack docs. — [Carly blog](https://www.usecarly.com/blog/how-to-pin-message-in-slack) (secondary, unverified)
- Slack moved bookmarks from an always-visible top bar into a single "Bookmarks" folder/tab in a layout change; a vendor (incident.io) calls this "frustrating" because bookmarks were previously always visible, and knows of no revert. Date of change not established in my sources (the help page "A new layout for channels and DMs" id 32368498524691 exists; I did not read it). — [incident.io docs](https://docs.incident.io/incidents/slack-bookmarks)
- Apps use bookmarks as a resource surface: incident.io's incident channels get bookmarks (homepage, severity, status); API-added bookmarks can only be appended to the end, which can reorder manually curated ones. — [incident.io](https://docs.incident.io/incidents/slack-bookmarks), [incident.io channel bookmarks](https://docs.incident.io/admin/channel-bookmarks)

### Inferences
- Slack went from several separate surfaces (bookmark bar, pins, channel details, canvas) to one unified tab strip with a hard cap, i.e. convergence on "one typed-item list per channel" rather than fixed slots.
- Pins are message-based (resource lives in conversation, added in-flow); bookmarks/folders are settings-style (added via "+"). Slack offers both and a canvas as the long-form "README".
- The default open edit permission (guests included) plus folder exception means anyone can alter the resource list; there is no per-resource approval.

### Gaps
- Official pin limit and who may pin; exact date/rationale of 2023-2026 changes (Slack blog on canvases/lists/tabs not read); Slack AI/Agentforce-in-channel scoping not researched; no user-research data on discoverability found.

## 2. Microsoft Teams: tabs, Files tab, shared channels, inheritance

### Takeaway
Teams channel structure = Posts + Files (fixed, backed by SharePoint) + user-added tabs. The Files tab is automatic and tied to a SharePoint folder; permissions flow from team membership, except private/shared channels that get their own site.

### Cited Findings
- Standard channels: Files tab maps to a folder per channel in the parent team site's default document library; all standard channels share one SharePoint site. Private and shared channels each get their own SharePoint site (Files tab = that site's default library), accessible only to channel members, and "can't be shared separately". — [Microsoft Learn: Teams and SharePoint integration (updated 2026-07)](https://learn.microsoft.com/en-us/sharepoint/teams-connected-sites)
- Inheritance: for standard channels team permissions sync to the site; for channel sites, permissions are inherited from the channel and are read-only in SharePoint; sensitivity of channel sites is inherited from the parent site. Shared channels: sharing with people outside the org who are not channel members is unsupported. — [Microsoft Learn](https://learn.microsoft.com/en-us/sharepoint/teams-connected-sites)
- Every team has an undeletable "General" standard channel. — [Microsoft Learn](https://learn.microsoft.com/en-us/sharepoint/teams-connected-sites)
- Per a Microsoft Q&A answer, there is no supported way to remap a channel's Files tab to an arbitrary existing folder; workaround is adding a SharePoint library/folder as a separate tab. — [Microsoft Q&A](https://learn.microsoft.com/en-us/answers/questions/5593507/how-to-create-teams-channels-that-sync-with-existi) (reported via search summary, page not read)
- Who may add tabs: reported (third-party, unverified) as a team-level "Member permissions" toggle allowing members to create/update/remove tabs; admins can restrict which apps can be pinned via app permission policies; forum users report "you don't have permission to use this app" errors and a missing "+" button (2023). Tabs can be created via Graph API only if the app is installed in the team. — [WPS guide](https://www.wps.com/office-quick-solution/others/who-can-add-tabs-to-microsoft-teams-channels/), [Tech Community thread](https://techcommunity.microsoft.com/discussions/microsoftteams/how-do-you-prevent-users-from-adding-a-custom-app-as-a-teams-tab/3585316), [Graph API](https://learn.microsoft.com/graph/api/channel-post-tabs)
- User complaint: "ms teams channels messing up my sharepoint documents" (Q&A thread; folder-per-channel confusion between Teams and SharePoint). — [Microsoft Q&A](https://learn.microsoft.com/en-us/answers/questions/5791109/ms-teams-channels-messing-up-my-sharepoint-documen)

### Inferences
- Teams shows the cost of a storage-backed fixed slot: the Files tab is always present and secure by inheritance, but the user cannot point it elsewhere, and permissions live in two systems (Teams and SharePoint).
- Different channel types having different storage (shared folder vs own site) is the main source of inheritance surprises.

### Gaps
- Numeric tab limit per channel not found; official Microsoft help for "add a tab" returned 404; Teams connectors/Workflows per-channel not researched.

## 3. Linear, Discord, Basecamp, Google Chat, Notion, GitHub

### Takeaway
Fixed-slot products (Basecamp, Google Chat, Teams Files) are discoverable by construction; free-form lists (Linear Resources, Slack tabs) are flexible; pins are the cheapest add flow but cap out (Discord 250 now, earlier 50).

### Cited Findings
- Linear: a project has a Resources section: "+" then add an external link (label optional, otherwise domain shown) or create a Document (Markdown, same editor as issues). Project Overview tab shows documents plus links to specs, design files, meeting notes. — [Linear docs project-overview (via search summary)](https://linear.app/docs/project-overview); also [project-documents](https://linear.app/docs/project-documents), [project-details](https://linear.app/docs/project-details). I could not fetch these pages directly (404), so details are from search summaries. Team-level vs project-level doc differences not confirmed.
- Discord: Pin Messages FAQ says each channel/DM supports up to 250 pins, a system message announces each pin, all members with channel access see pins. Many community posts (older) cite a 50-pin cap; users built separate "pinboard" channels or bots to copy pins as workaround. — [Discord Pin Messages FAQ](https://support.discord.com/hc/en-us/articles/221421867-Pin-Messages-FAQ) (as quoted by search; page itself returned 403), [Discord feedback: more than 50 pins](https://support.discord.com/hc/es/community/posts/18473941168023-Allow-more-than-50-pins-per-channel), [Pin limit thread](https://support.discord.com/hc/sv/community/posts/360055590111-Pin-Limit)
- Basecamp: each project has a fixed "dock" of tools (Message Board, To-dos, Docs & Files, Schedule, Campfire, Automatic Check-ins). Tools are switched on/off via the ••• menu ("Set up tools"/"Change tools"); turning one off removes it from the dock without deleting content; changes apply to everyone on the project. Basecamp 3 allowed multiple instances of a tool (2020 "multiple tools" update). — [Basecamp help](https://basecamp.com/help/3/guides/projects), [37signals update](https://updates.37signals.com/post/design-refresh-multiple-tools-and-plenty-more)
- Google Chat Spaces: tabs Chat, Shared (renamed from Files in 2024; sections Files, Links, Media) and Tasks. Shared content is collected automatically from what is posted; tasks can be created by members and assigned only to direct members, not group-added members. Removing a Google Group from a space removes those members' access to shared files. Space creator is manager. — [Google Chat help](https://support.google.com/chat/answer/7659784), [Workspace Updates 2024-03](https://workspaceupdates.googleblog.com/2024/03/access-and-sort-shared-files-in-google-chat-space.html)
- Notion: teamspaces are Open/Closed/Private. Pages inherit the teamspace default permissions; child pages inherit from parent; page-level overrides allowed; a user in several teamspaces keeps the most permissive access; Enterprise group custom permissions can only add, not reduce, vs teamspace default. — [Notion help: teamspaces](https://www.notion.com/help/guides/grant-access-teamspaces)

### Inferences
- Google Chat's "Shared" tab is the zero-effort model: resources are derived from messages automatically (no explicit add). Basecamp is the opposite: explicit typed tools. Linear/Slack sit between.
- "Most permissive wins" (Notion) and "group removal revokes files" (Google Chat) show inheritance surprises both grant and revoke.

### Gaps
- GitHub (org/repo/project README, pinned repos, org-level shared resources) not researched. Discord forum guidelines, resource channels and onboarding not found. Linear team-level vs project-level resource scoping unverified. Basecamp current (2026) tool list should be rechecked.

## 4. AI workspace products: knowledge attached to projects

### Takeaway
Claude and ChatGPT Projects use a fixed pair of slots (instructions + files/knowledge) scoped to the project, with role-based sharing (view/chat vs edit). Resources are uploaded copies, not live references to external systems in what I could verify.

### Cited Findings
- Claude Projects (classic): each project has its own chat history, a knowledge base (docs/text/code), and custom instructions. RAG mode turns on automatically on paid plans when knowledge nears context limits, expanding capacity up to 10x. Free accounts: 5 projects. — [Claude Help: What are projects](https://support.claude.com/en/articles/9517075-what-are-projects)
- Sharing (Team/Enterprise, classic only): "Can view" (see contents, chat) vs "Can edit" (change instructions and knowledge, manage members). A new beta version of projects "can't be shared with other members"; beta threads start with project instructions, files, repositories and memory. Admins can disable project sharing org-wide or by role (Enterprise). — [Claude Help](https://support.claude.com/en/articles/9517075-what-are-projects)
- Context is not shared across chats within a project unless added to the knowledge base. — [Claude Help via search](https://support.claude.com/en/articles/9517075)
- ChatGPT Projects: instructions apply only within the project and override global custom instructions; project memory is scoped to the project; sharing gives chat or edit access via invite/link; file/collaborator limits vary by plan and the help pages I saw conflict (e.g. 5 files/5 collaborators Free; 25 files/10 collaborators Plus/Go; 40 files/100 collaborators Pro; 40 files Business/Enterprise/Edu). In a shared project deleting a file removes it for everyone. — [OpenAI Help: Projects](https://help.openai.com/en/articles/10169521-projects-in-chatgpt) (via search summary; numbers conflicting, verify)

### Inferences
- Both AI products keep the slot count tiny and typed (instructions, files), give the project its own memory boundary, and make permission two-tier (use vs manage). That maps well to "agents may read/use a resource" vs "may modify it".

### Gaps
- Notion AI connectors, Slack AI/Agentforce in channels, Glean scoping, and Claude Projects connectors not found/researched.

## 5. Fixed typed slots vs free-form list vs pins: evidence

### Takeaway
No user-research evidence found directly comparing them. Available signals: caps and workarounds on pins, vendor complaint about burying bookmarks, and vendors converging on tab lists with caps.

### Cited Findings
- Pins hit caps and users build workarounds (separate pinboard channel, bots copying pins). — [Discord feedback](https://support.discord.com/hc/es/community/posts/18473941168023-Allow-more-than-50-pins-per-channel)
- Moving Slack bookmarks one click deeper was criticised by an app vendor because they were previously always visible. — [incident.io](https://docs.incident.io/incidents/slack-bookmarks)
- Slack's tab model caps at 15 tabs / 100 items. — [Slack Help](https://slack.com/help/articles/32562841868307)
- Basecamp's long-stated design is a small fixed set of tools per project, individually toggleable (see section 3). — [Basecamp help](https://basecamp.com/help/3/guides/projects)

### Inferences
- Caps exist in all of them (15/100 Slack, 250 Discord pins), suggesting unbounded lists rot or overwhelm; but I found no sourced measurement of rot.

### Gaps
- No Reddit/HN/forum evidence on link staleness, bookmark abandonment, or newcomer discoverability was found; searches returned none. Treat "rot" as an unproven hypothesis.

## 6. Added in-conversation vs from a settings screen; inheritance problems

### Takeaway
Slack and Discord let you add by acting on a message (pin) and via a "+" tab; Google Chat derives automatically; Linear/Basecamp add via explicit section UI. Inheritance problems documented: two permission systems (Teams/SharePoint), most-permissive-wins (Notion), tab-lock bypass via folders (Slack), group-removal revocation (Google Chat).

### Cited Findings
- Slack: pin from the message "..." menu; links/files via drag-and-drop into folder or "+" menu. — [Slack Help](https://slack.com/help/articles/32562841868307)
- Discord: pin posts a system message in channel so the addition is visible to everyone. — [Discord FAQ](https://support.discord.com/hc/en-us/articles/221421867-Pin-Messages-FAQ)
- Slack folder exception lets any member edit folder content even if tab editing is restricted to Channel Managers, a documented permission hole. — [Slack Help](https://slack.com/help/articles/32562841868307)
- Notion: most permissive access wins across teamspaces; Teams: channel-site permissions read-only in SharePoint. — [Notion](https://www.notion.com/help/guides/grant-access-teamspaces), [Microsoft Learn](https://learn.microsoft.com/en-us/sharepoint/teams-connected-sites)

### Inferences
- For Stafet: channel path nesting (`web/reviews` under `web`) could inherit resources with explicit override rather than mutable copies; the evidence argues for one permission system (not storage-backed separate ones), read-only visibility of inherited items, and visible "added by X" events in the channel.

### Gaps
- Complaints about inheritance in practice (beyond vendor docs) not found.
