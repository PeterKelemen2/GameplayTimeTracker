---
name: milestone-prompt
description: Write a ready-to-paste prompt that starts a new, mostly unattended Claude session implementing one roadmap milestone (M<n>), with Opus and Sonnet subagents picked by task complexity and the open decisions asked up front. Use when the user types /milestone-prompt M<n> or asks for a prompt to start implementing a milestone.
argument-hint: M<n>
---

# Milestone kickoff prompt

The user starts each milestone in a new session by pasting a prompt, and then leaves it to run. Write that prompt.
Do not start the implementation here; only research and write the prompt.

## 1. Find the milestone

- The argument names the milestone (`M4`, `4`, …). If there is none, take the first milestone in
  `docs/roadmap.md` that has no `**Done**` paragraph, and say which one you chose.
- If the milestone is already done, say so and stop.
- If the milestone before it is not done, warn the user, and still write the prompt only if they confirm.

## 2. Research (keep it quick)

- Read the milestone's section in `docs/roadmap.md`, and any gate or note around it.
- Read the ADRs and architecture docs that the section links to, and grep `docs/` for other mentions of the
  milestone (for example "in M4", "until M4") to find promises earlier work made to it.
- Check `docs/open-questions.md` for questions that touch this milestone.
- Look at `git log --oneline` for how the last milestone was run (ADRs first, then features, then a security
  review, then a docs pass and "mark done").
- Skim the code areas the milestone touches (`crates/`, `apps/`), enough to split the work and judge its
  difficulty. Do not read everything.

## 3. Find the decisions

List what the roadmap and ADRs leave open: choices of format, library, UX, scope or ordering that the new
session cannot settle from the docs or a sensible default. For each one, note the options and the one you would
recommend. Leave out choices that have an obvious default; the session can pick those and record them.

## 4. Write the prompt

Output one prompt in a single fenced code block, so the user can copy it. It must stand on its own: the new
session has not seen this conversation. Write it in plain, direct English. It contains:

1. **Goal.** Implement M<n> of `docs/roadmap.md` on the current branch. Copy in the milestone's bullets, and name
   the ADRs and docs to read first.
2. **Questions first.** Before any code, the session asks all open decisions in one `AskUserQuestion` round
   (several questions in one call, each with a recommended option first). List the decisions you found in step 3
   as a starting point, and tell the session to add any it finds while it plans. After that round the session
   runs unattended: for anything that comes up later, it picks the safest reasonable option, records it in an ADR
   or in `docs/open-questions.md`, and goes on. It does not stop to ask again unless continuing would do something
   destructive or irreversible.
3. **Plan.** Write new ADRs for the milestone's decisions first (next free number in `docs/decisions/`, same
   style as the existing ones), and align the docs. Then split the work into ordered tasks, each one ending in a
   commit that builds and passes its tests.
4. **Agents by complexity.** The main session plans, reviews and commits; subagents do the tasks.
   - Spawn with `model: "opus"` for hard tasks: new subsystems, security-sensitive code (paths, restore,
     import, auth, crypto, anything from the webview), concurrency, data formats and migrations, and reviews.
   - Spawn with `model: "sonnet"` for well-specified, local tasks: UI components to an agreed design, docs
     updates, tests for code that exists, wiring, mechanical refactors.
   - Give your own classification of the milestone's tasks as a starting point (a short list: task → model, and
     why).
   - Run independent tasks in parallel only in separate worktrees (`isolation: "worktree"`), and never two builds
     in the same `target/` at once. Brief each agent with the goal, files, ADRs and the tests it must add; review
     its diff before committing.
5. **Finish like the last milestones.** A security review of the whole milestone by an Opus agent, fixing what it
   finds; a docs pass so the docs match the code; a `**Done.**` paragraph in `docs/roadmap.md` in the style of the
   earlier ones; then push the branch and watch CI.
6. **Project rules** the session must keep (they are also in memory, but state them):
   - No pull requests: push to the branch directly and watch CI until it passes. If only a Windows test fails,
     rerun just that test with the manual one-test workflow, then do one full CI run.
   - `cargo clean` after each verified, committed step, but never while another build uses the same `target/`.
     Remove the `target/` of finished agent worktrees.
   - Diagrams in docs are Mermaid. No real local paths in docs; use placeholders such as `<prefix>`.
   - Commit messages in the repo's style: short imperative subject, with the ADR number when there is one.
7. **Report at the end:** what was done, what was decided without the user (with links to the ADRs or
   open questions), what is not tested (for example Windows-only paths), and anything left over.

Keep the prompt as short as these points allow: brief, not a copy of the docs.

## 5. After the prompt

Below the code block, list in two or three lines the decisions you put in the prompt, so the user can see what
the new session will ask them.
