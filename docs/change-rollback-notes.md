# Change rollback notes

A short rollback note makes infrastructure changes safer to review and easier to reverse under pressure.

## Include in the change description

- The resources, modules, or operators affected.
- The expected plan output and any resource replacement.
- Data migration steps and whether they can be reversed.
- The previous version or commit to return to.
- Signals that show the change is healthy, such as reconciliation status and error rates.

## Decide the rollback trigger

Name the condition that starts a rollback before deployment begins. Examples include failed reconciliation, a rising error rate, or a blocked dependency.

## After the change

Record the actual result, any manual steps taken, and follow up work. Close the note only after the health signals stay stable for the agreed period.
