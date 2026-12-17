---
name: progress
description: Estimate how far along the GTT rewrite is, as a percentage of the whole roadmap and of the first public desktop release. Use when the user types /progress or asks how far along the rewrite is.
---

# Rewrite progress

Report how far along the rewrite is, as percentages. Read only; change no files.

## Steps

1. Read `docs/roadmap.md`. It lists the milestones (M0, M1, …) in build order. A milestone is done when it has a
   `**Done**` paragraph. Also note the release milestone (the one that says "first public release").
2. Check git for work on milestones that are not done yet:
   - `git log --oneline legacy/v2..HEAD | wc -l` for the total number of commits on the rewrite.
   - `git log --oneline -30` to see the newest work.
   - For the first milestone that is not done, compare its bullets with the recent commits and the code
     (`crates/`, `apps/`). Mark each bullet as done, partly done or not started. Do not count a bullet as done
     only because a commit message names it: look for the code.
3. Weight the milestones by size, not by count. Base the size on the scope of the bullets:
   - Scaffolding and setup milestones are small.
   - A milestone that adds a new subsystem (a backend, a sync protocol, a storage format) is large.
   - The cloud milestones together are a second project: a new server, auth, sync and a web UI.
     Give each milestone a relative weight, and say what the weights are.
4. Work out two numbers:
   - **Whole plan:** the share of the weighted work in all milestones that is done. Count a partly done milestone
     by the share of its bullets that are done.
   - **To the first release:** the same, for the milestones up to and including the release milestone.
     Give each one as a range (for example 35–40%), because the weights are a judgment.

## Output

- One line with the two percentages first.
- A table: milestone, short title, status (✅ Done, 🟡 In progress with the done bullets named, ⬜ Not started).
- A short "How I got this" list: the raw count (done/total milestones), the weights, and why the weighted
  number differs from the count.
- Risks or caveats the roadmap itself states (for example, code paths tested only by CI). Do not invent others.

Keep it short. Say plainly that the percentages are an estimate based on scope, not measured effort.
