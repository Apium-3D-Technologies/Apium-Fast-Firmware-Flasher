# Commit conventions

- Group related changes into small commits.
- Use a lowercase prefix and an imperative subject. Aim for 50 characters.
- Add a body when the reason or impact needs context.
- Leave a blank line before the body. Wrap body lines at 72 characters.

```text
fix: Preserve the AVR bootloader during erase

Keep the recovery path available after clearing the application.
```

| Prefix | Use for |
| --- | --- |
| `feat:`, `fix:`, `perf:` | Features, fixes, performance |
| `refactor:`, `style:` | Behavior-preserving restructuring, formatting |
| `test:`, `docs:` | Tests, documentation |
| `build:`, `ci:` | Builds and dependencies, CI workflows |
| `chore:`, `repo:`, `revert:` | Maintenance, repository rules, reverts |
