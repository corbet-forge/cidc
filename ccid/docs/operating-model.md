# Operating model: CI/CD and forges

| | |
|---|---|
| Scope | How CI/CD, releases and forge replication work for every repository the platform serves, owned or contributed |
| Implemented by | `ccid` (checks, rendered CI files, releases) and `cfrg` (forge replication, relay, release upload) |
| Rule numbers | Source comments and documents in both repositories cite the rules below by number (`R6`, `R40`) and the aims and flows by `A` and `U` number. The numbers are stable references and are never reused. A number that is missing here belongs to a deployment choice of an operator, not to the software |
| Change rule | The rules state intent and stay fixed. Their consequences under a provider's terms are in section 3.5 and are re-derived when those terms change |

## 1. Aims

| ID | Aim |
|---|---|
| A1 | **Development speed first.** CI adds as little as possible: cached results, only the checks a change touches, no waiting. |
| A2 | **Low ceremony.** Members push directly to the default branch. Pull requests exist for discussion, not as a gate. |
| A3 | **Instant access.** Giving someone access works immediately, without per-person setup. |
| A4 | **One size fits all.** Every repository works the same way. No per-repository settings to maintain; everything is declarative. |
| A5 | **Frugal.** Use the least compute, traffic and money. No paid plans by default. No polling: everything is event-driven. |
| A6 | **Easy outside contribution.** People who do not use the primary forge can contribute, build and test where they are. |
| A7 | **Independence.** As independent of other providers as possible while staying part of the major software ecosystem (GitHub, GitLab, Bitbucket). A project never depends on another forge's build minutes. |
| A8 | **Get the most out of owned compute.** Compute is limited, so every available technique is used to get more work out of it: caching, reuse of results, running only what a change touches, cross-compiling, avoiding duplicate work. |

## 2. Concepts

| Term | Meaning |
|---|---|
| Forge set | The forges a repository can live on: Forgejo, GitHub, GitLab, Bitbucket. |
| Primary forge | The forge that holds the canonical repository. All other copies follow it. |
| Owned project | A project whose primary forge is Forgejo and that the platform serves fully. |
| Contributed project | Someone else's project that is contributed to. The platform adapts to it and touches nothing of it. |
| Copy | The same repository on another forge of the set (also called a mirror). |
| Own compute | Runners on hardware the operator controls: Linux runners and macOS and Windows build machines. |
| Backchannel | The path by which a contribution made on a copy (pull request, merge request) reaches the primary forge. |

## 3. Rules

### 3.1 Owned projects with Forgejo as primary forge

| ID | Rule |
|---|---|
| R1 | All CI/CD of the project runs on own compute through Forgejo Actions: checks, builds, tests, releases. |
| R2 | The project is replicated to **every** forge of the set. A repository is left out only by an explicit exclusion. |
| R3 | Each copy matches the primary as closely as the forge allows: visibility, license, description and other settings. |
| R4 | Git LFS payloads are **not** replicated to copies (free plans limit LFS storage). Copies carry the pointer files. There is no per-repository exception. |
| R5 | Outside contributions are expected on any copy. Every copy except Bitbucket has a backchannel: a pull or merge request there can be brought into the primary. Bitbucket is a git copy only (R55): a pull request there is not relayed, and the copy's description points contributors to GitHub, GitLab or Forgejo. |
| R6 | **No CI runs on any copy, whoever triggers it.** CI is switched off on every copy (GitHub Actions, GitLab CI, Bitbucket Pipelines). Outside contributors check their changes locally with the project's own documented command. A contribution reaches the project's CI only after it has been read and taken into the primary, and from then on it is the project's own code (R33). Outsider code never runs on own compute automatically. |
| R7 | None of the platform's actions (pushes, tags, mirroring, releases, automation) starts a CI run on a copy. Own work runs on own compute (R1). |
| R8 | Releases are built and published on the primary forge, then made available on every copy with identical files. |
| R9 | **Key metric for any use of another forge:** it must not draw on a CI budget that has to be paid, and it must not cause the provider undue cost that could lead it to flag the accounts. Usage on an account counts against it even when others trigger it, so CI on copies is off entirely (R6). |
| R63 | **Replication is automatic.** A repository that is created, renamed, transferred or changed in visibility on Forgejo gets its copy on every forge of the set, with the settings of R42, without a manual step. Where a copy goes and how it is set up follows from the repository's declared properties (organisation, visibility, kind, content), never from a list of named repositories. |
| R64 | **A copy on every forge the provider allows, Bitbucket included.** Repositories with Git LFS content are no exception: their copies carry the pointer files only (R4). |
| R72 | **One CI tool for every repository.** Every repository uses the same CI tool and manifest (`ccid`, `.ci/ccid.toml`). A repository's local gate runs the same jobs as its CI (R62). |
| R73 | **GitHub holds a full copy of every Forgejo repository,** matching the primary's visibility (R2, R3, R42). Writes to GitHub are paced (R9); pacing changes the speed of replication, not its placement. |

### 3.2 Contributed projects

| ID | Rule |
|---|---|
| R10 | The project's own CI and conventions apply. Nothing is imposed on it and own compute is not involved. |
| R11 | The tools adapt: they work in that project's environment without assuming the operator's forge, runners or caches. Nothing of the tooling enters the project's repository unless its maintainers ask for it. Own compute and caches may be used for one's own work on the project; the project's CI never runs on own compute. Its releases and issues are not mirrored or relayed. |

### 3.3 Releases (owned projects)

| ID | Rule |
|---|---|
| R20 | Versions follow semantic versioning. Releases are deliberate, never per commit. |
| R21 | The version decides the platform set: a minor version builds every declared platform; a patch version builds Linux x86_64 only. |
| R22 | Platforms are built on own compute: cross-compiled where that is faster, macOS and Windows on build machines. Foreign architectures are built, not run. |
| R23 | A started release runs to publication by itself when every step is green. |
| R24 | Every copy offers the primary's releases with identical files, delivered as in R45. |
| R67 | **Registry publishing has one path.** The release job on own compute is the one publisher of a repository's packages, with one scoped key per registry and no trusted-publisher setup (those need CI on GitHub or GitLab, which R6 rules out). A package's `repository` and `homepage` name its primary forge URL (R44). |
| R68 | **Downstreams publish pointer releases.** A downstream (R34) publishes each upstream release as a pointer release: the same tag, no files of its own, and a body that links the upstream release and its files. |

### 3.4 Cross-cutting

| ID | Rule |
|---|---|
| R30 | No polling. Triggers are events (webhooks, job dependencies, dispatch by the finishing step). The single exception is the one daily run (R49). |
| R31 | No credentials that expire and must be renewed by a person. Credentials are limited to the narrowest scope. Where a provider offers no non-expiring credential, the credential renews itself automatically (`cfrg daily` runs a renewal step). |
| R33 | Everyone with write access is trusted to run CI on own compute. Runs from people without write access wait until the code has been read and the run approved. |
| R34 | A private repository built on a public one (a downstream) follows every green commit of its upstream automatically, merges only when clean and green, and keeps the same version and tags. A defect in the downstream's own content holds back its merge until it is fixed ([upstream sync](upstream-sync.md)). |
| R35 | Owned projects get automatic dependency and security update tooling. It runs on Forgejo on own compute, against the primary, never on the copies. How it learns about new versions and advisories: R49. Contributed projects use whatever their maintainers use (R10). |
| R36 | **Backchannel.** Every forge reports a new pull or merge request on a copy to the event receiver (no polling) and a notice appears on the primary forge. A reviewer reads the contribution and reports what it does and any risk. On the maintainer's decision one command takes the contribution into the primary. Only then does CI run it. The copy's pull request closes by itself when the commits reach its base through mirroring. Before take-in, outside code never reaches the primary and cannot start CI. |
| R37 | **Every forge is a full participant, Forgejo is the router.** People watch the forge they use, which is usually not Forgejo. Everything that happens on one forge (code, issues, pull requests, wiki) is routed through Forgejo to every other forge of the set. |
| R38 | **Issues are everywhere.** An issue opened on any forge appears on every forge. A comment, label, close or reopen on any forge reaches the same issue on every other forge. One logical issue exists once per forge, linked to its siblings. |
| R39 | **Contributions are everywhere.** A pull or merge request submitted on any forge appears as a pull or merge request on every other forge (Bitbucket excepted, R55), crediting its author. Taking it in (R36) and closing it on any forge closes it on all of them. Carrying a contribution to other forges starts no CI anywhere (R6) and lets no outside code reach CI before it is taken in (R36). |
| R40 | **Wiki.** The anchor is the Forgejo wiki; it is written there. Every other forge gets a copy of it where that costs nothing (R9): the wiki is pushed to GitLab copies and to public GitHub copies. Where a forge cannot hold it for free, the copy links to the wiki on a forge where the same readers can see it. |
| R41 | **Relay identity and credit.** Relayed issues, comments and pull or merge requests are posted by a dedicated automation identity on each forge, never by a person's account. Every relayed post names its author and origin with a link, and mentions the author's account on that forge where it is known. Contributed commits are taken in unchanged (no squash, original author), so code credit is real on every forge. |
| R42 | **Copy settings.** Every copy matches the primary in visibility, license, description, homepage, topics, default branch, archived state and tags. Issues are on (R38); the wiki is on where free, otherwise linked (R40); CI is off (R6); automatic update tools are off on copies (R35). |
| R43 | **Members on copies.** A member of a project on Forgejo gets the same membership on every forge where they have an account (one identity table per person): read on private copies, triage (labels, assign, close, reopen) everywhere. Nobody gets write or merge on a copy; code enters only through the primary (R36). The default branch of every copy is protected so that only the mirroring can push. (Today `cfrg` plans the member changes and applies none: [access sync](https://git.corbet.ch/corbet-forge/cfrg/src/branch/main/docs/access-sync.md).) |
| R44 | **The primary forge of owned projects is always Forgejo,** unless an exception is declared for a project. |
| R45 | **Releases on copies.** Release files reach each copy through that forge's API, uploaded from the primary's side with the relay identity: no CI on the copy (R6) and no use of a home uplink. Bitbucket copies carry git and tags only. |
| R46 | **Registry publishing** that a forge offers only through its CI (for example JSR through GitHub's OIDC) is done from the primary's side with a registry key instead, provided that key needs no renewal (R31). Otherwise that registry is not published to. |
| R47 | **Security and dependency work is visible.** What the platform does for a project (updates, advisories checked, fixes) is shown on every forge: a status line in the README, a policy block in the security policy file and a section in the release notes (`docs/security.md`). |
| R48 | **Fully automatic dependency and security updates.** Fixes and version bumps are made, tested and merged into the primary automatically when the tests are green, with no human in the loop. The tests are the contract: an update whose tests are red is not merged, it is handed to the maintainers to fix and stays visible as an issue on every forge (R38). |
| R49 | **The one scheduled run.** Registries and advisory databases emit no events that can be received, so one run per day checks every owned repository's dependencies against the advisory databases and for new versions. The same daily run reconciles drift that the automation did not cause. It is the only schedule in the system (the exception to R30). |
| R50 | **What the relay carries.** Issues: creation, edits by their author, comments, labels, close, reopen and deletions (a deletion by the author or a maintainer on any forge deletes all copies, within hourly caps). Assignees only where the identity table knows the person on that forge. Not relayed: milestones, locks, reactions. Confidential issues and security advisories are never relayed. |
| R51 | **Abuse gate.** The object on Forgejo is made at once. Fan-out to the other forges is gated by the abuse screen: `hold_all` (the default) keeps every new outside request on Forgejo for a person, `rate_limit` lets it through and leaves the per-author daily cap (5 new objects per author per day by default) as the only brake. |
| R52 | **Contributions on Forgejo are notices.** On Forgejo a contribution appears as an issue labelled `contribution`, with links to its siblings, not as a pull request; no outside commit is stored on Forgejo before take-in. Take-in is one command run by a maintainer: fast-forward, otherwise a merge commit, never rebase or squash, so the pull requests on the copies close as merged ([take-in](https://git.corbet.ch/corbet-forge/cfrg/src/branch/main/docs/take-in.md)). It uses the maintainer's own git credential. |
| R53 | **Review.** Take-in needs a review of the notice by a named reviewer for exactly the head that is taken in; a contribution that moved after the review is reviewed again. |
| R54 | **Commit signing.** Commits written by a person are signed. Merge commits made by machines (the downstream sync is one) are unsigned and carry a trailer that names the automation and the upstream commit they merge (`Upstream-Sync:` for the downstream sync). No signing key is placed on the runners for them. |
| R55 | **Existing software first.** Where an existing, maintained tool (preferably from the Forgejo ecosystem) can meet these rules, it is used instead of new code. If Bitbucket is the only forge that keeps such a tool from covering a rule, Bitbucket is reduced to a git copy (Forgejo's native push mirror) for that rule. |
| R56 | **Forgejo is the platform; cfrg fills only the gaps.** Code is copied by Forgejo's native push mirrors (which cfrg configures). Events come from Forgejo webhooks and system hooks. Signals from GitHub and GitLab are received by one small signed receiver (`cfrg-serve`), which runs the relay and the release upload itself, in process. Who is who comes from the identity table. Settings and releases: Forgejo is the source. Dependencies and security: Renovate. cfrg's own logic is the relay of issues and pull requests between forges, the wiki push and the release upload; the mapping of linked objects lives in one small PostgreSQL schema (markers alone would duplicate issues because forge search indexes lag). |
| R57 | **cfrg is a public project** under LGPL-3.0-only with the linking exception: one placement file, a container image and a Nix flake, usable without the operator's infrastructure. Drivers: `cfgj` (Forgejo), `cghb` (GitHub), `cglb` (GitLab), `cbkt` (Bitbucket). The F3 format is not adopted. |
| R58 | **No new performance costs.** Every new component is measured before rollout and must not slow down development work. Background work (the daily run, dependency updates and their CI, backfills) runs at the lowest priority and yields to development work. |
| R62 | **Nothing is computed twice.** Every check, build and test result is keyed by its content (the tree plus the tool and toolchain identity) and stored once in the shared verdict store. A local run, a landing-queue batch, the push after landing, a pull request and the merge of the same tree all reuse that one result; a release reuses the build of its commit ([verdicts](verdicts.md)). |
| R65 | **Least privilege.** Every credential carries exactly the rights its job needs and no more. |
| R70 | **Jobs ask for a system, not a size.** A job names the system it needs (`runs_on`: `linux`, `macos` or `windows`), never a size class. |

### 3.5 Provider constraints behind the rules

The rules above do not change when a provider changes its terms; their consequences do. This table applies R9 to the providers' terms as the code assumes them. It is never a rule of its own.

| Provider | Constraint | Consequence |
|---|---|---|
| GitHub | Usage on an organisation counts against it whoever triggers it. Abuse through outside pull requests can lead to disabled Actions or flagged accounts. | Actions and Dependabot are switched off on every copy. The relay identity is a GitHub App. Writes go through one paced writer (the gate). |
| GitLab | Runner minutes count against the namespace's allowance. On the free plan, service-account keys expire after at most a year. | CI is off on every copy. The relay identity is one service account whose key renews itself (R31). |
| Bitbucket | Pipeline minutes count against the workspace allowance. The free plan has no download area. Issues and wikis were removed from Bitbucket Cloud. | Pipelines are off. Copies carry git and tags only (R55); the description links to the GitHub or Forgejo copy for issues and the wiki. |

## 4. Typical flows

| ID | Flow |
|---|---|
| U1 | A maintainer pushes to the default branch of an owned project and its checks run on own compute at once, reusing every result that the change did not affect. |
| U2 | An outside contributor on GitHub, GitLab or Bitbucket builds and tests the change locally with one documented command, then opens a pull request on the copy. |
| U3 | A maintainer brings an accepted contribution from a copy into the primary repository. |
| U4 | A maintainer contributing to someone else's project works with that project's CI; the tools do not get in the way. |
| U5 | A maintainer gives a person access and they can push and run CI immediately. |
| U6 | A user of a project downloads a release from the forge they use and gets exactly the files of the primary release. |
| U7 | The maintainer of a private downstream receives every green upstream commit without doing anything. |
| U8 | A maintainer starts a release once and it builds, tests and publishes on every platform its version calls for, on own compute. |
| U9 | A user on GitLab opens an issue. A user on GitHub who has the same problem finds it on GitHub and comments there; the comment is visible on GitLab. |
| U10 | A maintainer answers or closes an issue on whichever forge they are on, and every forge shows the answer and the new state. |
| U12 | A reader on any forge finds the project's wiki on their forge, or a link to where they can read it. |
| U13 | A maintainer creates a repository on Forgejo (or renames it, or changes its visibility) and its copies appear on every forge with matching settings (R63, R64). |
| U14 | A maintainer never handles dependency updates: a green one merges by itself, a red one becomes an issue (R48). |
