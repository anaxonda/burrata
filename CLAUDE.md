# Agent instructions for Burrata

- **Builds and tests:** follow [`docs/ci-builds.md`](docs/ci-builds.md).
  - Use GitHub CI for optimized release builds and full test suites. Push only with the user's approval.
  - Locally, run only focused tests and live playback qualification, using the CI-built artifact, under the local resource rules in that document.
  - Never sit idle waiting for CI: watch runs in the background and continue with independent work (see "Working while CI runs" in that document).
- **The current release plan and qualification evidence** live in `docs/nov-todo-plan.md`.
