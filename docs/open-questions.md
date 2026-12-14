# Open questions

Each question here needs a decision before the milestone named in brackets. When a question is decided, move the
answer into the relevant document or ADR and delete the question from this list.

The Proton and Wine matching question is now a gate in the [roadmap](roadmap.md#m1-tracking-core), and S3 storage and
federation are in the [backlog](roadmap.md#backlog).

## Cloud

1. **Telling users about admin access** [M7]. When an admin unlocks a user's saves, should that user be notified, for
   example with a banner on their next login? Should users be able to read the audit entries about their own data?
2. **Ranking edge cases** [M8]:
   - Should a user be able to opt out of rankings while staying public otherwise?
   - What is the minimum playtime before a user appears in a per-game ranking? Without one, a 2-minute session ranks.
