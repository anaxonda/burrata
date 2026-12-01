# Agent instructions for Burrata (Claude)

- **Start here if you're coordinating work or taking over the orchestrator role:** [`docs/orchestration.md`](docs/orchestration.md). It covers roles, agents, the review protocol, approvals, live checks and privacy rules.
- **Builds and tests:** follow [`docs/ci-builds.md`](docs/ci-builds.md).
  - Use GitHub CI for optimized release builds and full test suites. Push only after review and approval.
  - Locally, run `scripts/burrata-dev check` before Rust pushes, plus focused tests and live checks under the local resource rules.
  - Never sit idle waiting for CI.
- **The current plan and status:** [`docs/nov-todo-plan.md`](docs/nov-todo-plan.md) (see "Current state").
- **Binding specs:** [`docs/specs/`](docs/specs/).
- **User request addenda:** [`docs/plans/user-request-addenda.md`](docs/plans/user-request-addenda.md).
