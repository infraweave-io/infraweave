# Maintaining the knowledge base

## Structure

- Every folder has an `index.md` that lists its children and says when to read each one.
- Go from high level to low level.
- A new page must be listed in its folder's `index.md`.
- Link to other pages and READMEs instead of copying them.
- Implementation details of a service stay with the code: the service's README, or the Terraform that deploys it.
- Don't put any of this in `docs/`, which is published.

## Where a page goes

| Content | Place |
|---|---|
| About one component: what is expected of it | `architecture/<component>` |
| How components work together | `architecture/` |
| A rule that spans components | `principles/` |

## Splitting and nesting

- One topic per page. Don't let a page grow to cover several.
- If someone changing one part has to read unrelated content, split it.
- To split `topic.md`: make a folder `topic/` with an `index.md` and one page per topic.
- The index gives the overarching picture and says when to read each child. It doesn't repeat their content.
- Nest again the same way when a child grows. Update the links that pointed to the old page.

## Outdated information

- Remove it: rules that no longer apply, fixed known gaps, answered `TODO`s, links to things that are gone.
- Don't strike it through or mark it deprecated. Git has the history.
- Remove it in the change that made it outdated, or when you notice it. If unsure whether it is outdated, ask.
- Delete emptied pages and their index entries.

## Page format

1. **Rule**: what to do, and why.
2. **Do / Don't**: examples, where they help.
3. **Known gaps**: existing code that breaks the rule. Name files, not line numbers. Remove an entry when it is fixed.
4. **TODO**: what is not yet decided or written.

## TODOs

TODOs are to be resolved, **incrementally**, not all at once.

- When your task touches a topic with a `TODO`, resolve that part in the same change.
- Write only what you can verify in the code, or what a maintainer has decided. If it is a decision, ask.
- Leave the rest of the `TODO` in place.
- Don't start a change just to clear every `TODO`.
