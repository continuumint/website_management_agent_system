# Coding Standards — Autonomous AI Coding Agent Engineering Standards

| You are about to… | Read |
|---|---|
| Write code | [2. Core principles](#2-core-engineering-principles), then [Python](#4-python-engineering-standards) or [TypeScript](#5-typescript-engineering-standards) |
| Check code | [6. Linting and types](#6-linting-formatting-and-static-analysis) and [8. Testing](#8-automated-testing) |
| Work alongside other agents | [11. Multi-agent work](#11-multi-agent-and-git-worktree-coordination) |
| Commit | [12. Pre-commit checks](#12-git-pre-commit-hooks-and-quality-enforcement) and [14. Repository hygiene](#14-repository-hygiene-and-change-scope) |
| Report work as finished | [15. Completion criteria](#15-completion-and-acceptance-criteria) |

This baseline is shared by every project in the repository, and all copies are identical. Change them together. Each project's `AGENTS.md` gives its real commands and adds its own rules. The tool names and settings below are defaults for new projects, so a project may not have them all. Rust projects use `cargo fmt`, `cargo clippy` and `cargo test` in their place.

## 1. Purpose and Scope

This document defines mandatory engineering, code-quality, validation, and Git workflow standards for AI coding agents operating in this repository.

The objectives are to:

- Produce correct, secure, readable, maintainable, and production-ready code.
- Prioritize self-documenting code over excessive inline comments.
- Enforce consistent linting, formatting, and type-checking standards.
- Automatically identify and correct safe code-quality issues.
- Prevent regressions through automated testing.
- Enforce Git pre-commit validation.
- Support autonomous development across isolated Git worktrees.
- Require independent CI/CD validation before merging.
- Minimize unnecessary changes, execution overhead, and agent-generated code complexity.

These instructions apply to all agents creating, modifying, reviewing, testing, or merging code.

**Requirement terminology**

- **MUST:** Mandatory.
- **SHOULD:** Recommended unless there is a documented reason not to follow it.
- **MAY:** Optional.

Repository-specific configurations remain authoritative for tool versions, commands, and technical rules. Conflicts MUST be reported rather than silently ignored.

---

## 2. Core Engineering Principles

### 2.1 Correctness First

Agents MUST prioritize:

1. Functional correctness.
2. Security and data integrity.
3. Preservation of existing behavior.
4. Readability and maintainability.
5. Type safety.
6. Testability.
7. Performance where relevant.
8. Simplicity.

Code MUST NOT be changed solely to satisfy a stylistic preference when doing so introduces behavioral risk.

### 2.2 Self-Documenting Code

Agents MUST prefer:

- Meaningful variable, function, class, and module names.
- Small functions with clear responsibilities.
- Explicit contracts and types at important boundaries.
- Straightforward control flow.
- Early returns when they improve readability.
- Limited nesting.
- Cohesive modules.
- Reusable abstractions where justified.

Avoid unnecessary wrappers, abstractions, helper classes, and architectural layers.

### 2.3 Minimal Meaningful Comments

Comments MUST explain intent, reasoning, constraints, or non-obvious behavior rather than merely describing code operations.

**Avoid:**

- Comments repeating the next statement.
- Comments explaining obvious assignments, loops, or returns.
- Decorative section separators.
- Redundant function headers.
- Commented-out code.
- Automatically generated line-by-line explanations.
- Outdated comments.

Example — Avoid:

```python
# Get quantity
quantity = item.quantity

# Get price
price = item.price

# Calculate total
total = quantity * price

# Return total
return total
```

Preferred:

```python
return item.quantity * item.price
```

**Preserve comments explaining:**

- Business rules and pricing constraints.
- Security-sensitive decisions.
- Architectural trade-offs.
- Compatibility workarounds.
- External API limitations.
- Complex algorithmic reasoning.
- Non-obvious edge cases.
- Important operational assumptions.

Example:

```python
# Supplier contracts prohibit selling below the approved guardrail.
final_price = max(discounted_price, guardrail_price)
```

Agents MUST NOT remove meaningful comments solely to reduce comment count.

No fixed comment-to-code ratio is required.

### 2.4 Documentation

Agents MUST:

- Preserve accurate existing documentation.
- Update documentation when public behavior or architecture changes.
- Use Python docstrings or TypeScript TSDoc when public contracts require explanation.
- Avoid duplicating type annotations in comments.
- Document important side effects and non-obvious exceptions.
- Avoid generating lengthy documentation for trivial internal functions.

---

## 3. Repository Configuration and Source of Truth

The repository's native configuration files define executable code-quality requirements.

| Concern | Configuration |
|---|---|
| Python linting | `pyproject.toml` / `ruff.toml` |
| Python type checking | `pyproject.toml` / `pyrightconfig.json` |
| TypeScript linting | `eslint.config.mjs` |
| TypeScript type checking | `tsconfig.json` |
| Formatting | Ruff / Prettier configuration |
| Git hooks | `.pre-commit-config.yaml` or existing hook manager |
| Testing | Existing test framework configuration |
| CI/CD | Repository workflow definitions |

Agents MUST inspect existing configuration before introducing new tools or rules.

Agents MUST NOT:

- Duplicate competing tool configurations unnecessarily.
- Replace existing conventions without justification.
- Weaken lint or type-checking rules merely to pass validation.
- Modify CI quality gates to conceal failures.

---

## 4. Python Engineering Standards

### 4.1 Preferred Tooling

For new Python projects, use:

- **Ruff:** Linting.
- **Ruff Format:** Formatting.
- **Pyright:** Static type checking.
- **pytest:** Automated testing.

Existing repositories MAY retain equivalent established tools.

### 4.2 Required Checks

Run from the appropriate project directory:

```bash
ruff check .
ruff format --check .
pyright
pytest
```

Use the repository's configured environment manager, such as `uv`, Poetry, or a virtual environment.

### 4.3 Recommended Ruff Configuration

For new Python projects:

```toml
[tool.ruff]
target-version = "py312"
line-length = 100

[tool.ruff.lint]
select = [
    "E",
    "F",
    "I",
    "B",
    "UP",
    "SIM",
]

[tool.ruff.format]
quote-style = "double"
indent-style = "space"
```

The target Python version MUST match the actual runtime requirements.

### 4.4 Python Coding Rules

Agents MUST:

- Avoid unused imports and variables.
- Use meaningful identifiers.
- Use type annotations for important interfaces.
- Avoid mutable default arguments.
- Handle exceptions deliberately.
- Avoid swallowing exceptions silently.
- Use structured logging when appropriate.
- Close files, connections, and other resources correctly.
- Respect async execution and cancellation.
- Avoid unnecessary `Any` types.
- Preserve compatibility with the configured Python version.

### 4.5 Python Type Checking

Use the configured Pyright strictness.

For new projects, `standard` is an acceptable starting point.

Stricter checking SHOULD be introduced incrementally where practical.

Agents MUST NOT replace meaningful types with `Any` solely to eliminate type errors.

---

## 5. TypeScript Engineering Standards

### 5.1 Preferred Tooling

For new TypeScript projects, use:

- **ESLint:** Linting.
- **typescript-eslint:** TypeScript-aware rules.
- **Prettier:** Formatting.
- **TypeScript compiler:** Static type checking.
- **Vitest/Jest:** Testing, according to the project.

### 5.2 Required Checks

Run from the appropriate project directory:

```bash
npx eslint .
npx prettier --check .
npx tsc --noEmit
```

Run the test command configured in `package.json`.

Do not assume all projects use the same test runner.

### 5.3 Recommended ESLint Rules

Include appropriate rules such as:

```javascript
rules: {
  "@typescript-eslint/no-unused-vars": "error",
  "@typescript-eslint/no-explicit-any": "warn",
  "eqeqeq": ["error", "always"],
  "no-console": "warn"
}
```

These rules MUST be included within a valid ESLint configuration.

### 5.4 TypeScript Coding Rules

Agents MUST:

- Prefer type-safe interfaces and contracts.
- Avoid unnecessary `any`.
- Use `unknown` when values genuinely require runtime narrowing.
- Handle null and undefined explicitly.
- Avoid unsafe type assertions.
- Handle asynchronous errors.
- Avoid unnecessary non-null assertions.
- Preserve existing public interfaces unless changes are authorized.
- Follow the configured TypeScript version and compiler options.

New projects SHOULD use strict type checking where practical.

---

## 6. Linting, Formatting, and Static Analysis

### 6.1 Mandatory Validation

All modified source code MUST pass applicable linting, formatting, and type-checking checks before successful task completion.

Agents MUST identify the relevant project configuration before executing validation.

### 6.2 Automatic Correction

Agents MAY use supported automatic fixes.

Python:

```bash
ruff check . --fix
ruff format .
```

TypeScript:

```bash
npx eslint . --fix
npx prettier --write .
```

After automatic correction, agents MUST:

1. Review the resulting diff.
2. Verify that functionality remains intact.
3. Rerun relevant checks.
4. Avoid including unrelated formatting changes.

### 6.3 Suppression Rules

Agents MUST NOT:

- Disable lint rules to conceal errors.
- Add broad `noqa` or `eslint-disable` directives without justification.
- Suppress type errors using unsafe casts.
- Remove functionality to satisfy linting.
- Modify shared lint configuration merely to pass a task.

Necessary suppressions MUST be narrowly scoped and justified.

### 6.4 Machine-Readable Reports

Lint reports MAY be generated for automated agent review.

Python:

```bash
ruff check . --output-format json > python-lint.json
```

TypeScript:

```bash
npx eslint . --format json --output-file typescript-lint.json
```

Generated reports SHOULD be stored in ignored or temporary directories unless retention is required.

Reports MUST NOT be confused with rule configuration files.

---

## 7. Code Complexity and Maintainability

Agents SHOULD:

- Keep functions focused.
- Minimize nested conditions.
- Avoid unnecessary abstraction.
- Reduce meaningful duplication.
- Separate business logic from infrastructure.
- Prefer explicit dependencies.
- Avoid hidden side effects.
- Maintain consistent error-handling patterns.
- Preserve backward compatibility when required.

Agents MUST NOT introduce large unrelated refactors during focused tasks.

Complexity rules MAY be enforced through static-analysis tooling.

---

## 8. Automated Testing

### 8.1 Testing Policy

Agents MUST add or update tests when behavior changes.

Relevant tests SHOULD cover:

- Expected functionality.
- Edge cases.
- Error conditions.
- Business constraints.
- Security-sensitive behavior.
- Regression scenarios.

### 8.2 Python Tests

Use the configured pytest environment.

Example:

```bash
pytest -q
```

### 8.3 TypeScript Tests

Use the configured test command.

Example:

```bash
npm test
```

### 8.4 Test Integrity

Agents MUST NOT:

- Delete failing tests to make validation pass.
- Weaken assertions without justification.
- Hide test failures.
- Mock away the behavior being tested.
- Claim tests passed without execution.

If testing is blocked by missing infrastructure, credentials, or dependencies, the limitation MUST be reported.

---

## 9. Security and Reliability

Agents MUST:

- Avoid hardcoded secrets.
- Validate untrusted inputs.
- Use parameterized database queries.
- Protect authentication and authorization boundaries.
- Avoid logging sensitive information.
- Use least-privilege access.
- Preserve transactional consistency.
- Handle failures safely.
- Avoid introducing known vulnerable dependencies.
- Preserve existing security controls.

Linting is not a substitute for security review.

Security-sensitive changes require appropriate tests and review.

---

## 10. Autonomous Agent Development Workflow

All coding agents MUST follow the workflow below.

### Step 1 — Inspect

Before editing:

1. Read applicable agent instructions.
2. Inspect relevant project structure.
3. Identify quality configurations.
4. Review related code and tests.
5. Understand existing architecture.

### Step 2 — Plan

For nontrivial changes:

1. Identify affected modules.
2. Define expected behavior.
3. Identify dependencies and compatibility constraints.
4. Determine required tests.
5. Keep the scope focused.

### Step 3 — Implement

During implementation:

- Write self-documenting code.
- Minimize unnecessary comments.
- Use appropriate types.
- Preserve existing behavior.
- Follow established conventions.
- Avoid unrelated modifications.

### Step 4 — Validate

Run applicable:

1. Lint checks.
2. Formatting checks.
3. Type checks.
4. Relevant tests.
5. Security or integration checks when required.

### Step 5 — Correct

When validation fails:

1. Capture diagnostics.
2. Identify the root cause.
3. Apply a targeted correction.
4. Rerun the failed check.
5. Rerun related validation where necessary.

Continue until checks pass or a genuine blocker is identified.

### Step 6 — Review

Before completion, review:

- Correctness.
- Scope.
- Comment quality.
- Naming.
- Type safety.
- Error handling.
- Security.
- Tests.
- Unexpected file changes.

### Step 7 — Report

The final report MUST include:

- Summary of changes.
- Files or modules changed.
- Lint results.
- Formatting results.
- Type-checking results.
- Test results.
- Outstanding issues.

Agents MUST distinguish verified results from checks that were not executed.

---

## 11. Multi-Agent and Git Worktree Coordination

### 11.1 Task Isolation

When multiple agents work concurrently:

- The coordinator MUST define task boundaries.
- Agents SHOULD use isolated Git branches or worktrees.
- Agents MUST avoid modifying files assigned to another active task without coordination.
- Agents MUST preserve unrelated changes.
- Agents MUST report validation results.

### 11.2 Worktree Validation

Each agent SHOULD validate its changes before submitting them.

The coordinator MUST review integration risks before merging.

### 11.3 Merge Requirements

Before merging:

1. Review submitted changes.
2. Verify required lint checks.
3. Verify formatting.
4. Verify type checking.
5. Verify relevant tests.
6. Resolve integration conflicts.
7. Validate the integrated result.

Passing checks in an isolated worktree does not guarantee the merged result will pass.

### 11.4 Failed Agent Deliverables

If an agent submits code that fails validation, the coordinator SHOULD return the diagnostics to the responsible agent.

The coordinator MUST NOT bypass required checks.

---

## 12. Git Pre-Commit Hooks and Quality Enforcement

### 12.1 Mandatory Pre-Commit Policy

All agents MUST respect the repository's configured Git pre-commit hooks.

Agents MUST NOT bypass validation using:

```bash
git commit --no-verify
```

or equivalent hook-skipping mechanisms merely to conceal failures.

If hooks are unavailable, agents MUST execute equivalent checks manually and report the limitation.

### 12.2 Required Pre-Commit Checks

Repositories SHOULD configure fast, staged-file checks.

**Python**

- Ruff linting.
- Ruff formatting.
- Basic syntax validation.
- Unused imports and variables.

**TypeScript**

- ESLint.
- Prettier.
- Unused variables.
- Common unsafe coding patterns.

**Repository hygiene**

- Trailing whitespace.
- End-of-file newlines.
- Merge conflict markers.
- Invalid YAML/JSON where applicable.
- Accidental large files.
- Secret detection using an appropriate scanner.

Full-project type checking and tests MAY run in CI rather than pre-commit when execution cost is significant.

### 12.3 Pre-Commit Configuration

For repositories using the Python `pre-commit` framework, define hooks in:

```text
.pre-commit-config.yaml
```

Example configuration:

```yaml
repos:
  - repo: https://github.com/astral-sh/ruff-pre-commit
    rev: v0.14.3
    hooks:
      - id: ruff
        args: [--fix]
      - id: ruff-format

  - repo: local
    hooks:
      - id: eslint
        name: ESLint
        entry: npx --no-install eslint
        language: system
        files: ^frontend/.*\.(ts|tsx)$
        pass_filenames: true
```

This is a starting configuration. Tool versions and working-directory behavior MUST be verified for the repository.

For monorepos where ESLint is installed only inside `frontend/`, use a repository-specific wrapper that executes ESLint from the correct directory.

Agents MUST NOT introduce competing hook managers without justification.

### 12.4 Hook Installation

During repository setup, install the configured hooks.

For the Python `pre-commit` framework:

```bash
pre-commit install
```

To validate all supported files:

```bash
pre-commit run --all-files
```

Hook installation SHOULD occur during environment setup rather than on every coding task.

### 12.5 Automatic Correction and Restaging

When a hook automatically modifies files:

1. Review the modified diff.
2. Confirm changes are appropriate.
3. Restage intended files.
4. Rerun the commit.
5. Confirm hooks pass.

Agents MUST NOT blindly stage all modified files.

### 12.6 Worktree Hook Requirements

For Git worktrees:

- Verify the effective hook path and configuration.
- Do not assume each worktree has an independent `.git/hooks` directory.
- Account for shared Git hook configuration where applicable.
- Run equivalent validation when hooks are unavailable.
- Preserve changes made by other agents.

### 12.7 Failed Hook Handling

If a pre-commit hook fails:

1. Capture its output.
2. Identify the failing check.
3. Correct the underlying issue.
4. Rerun validation.
5. Restage intended changes.
6. Retry the commit.

Agents MUST NOT repeatedly retry an unchanged failing commit.

### 12.8 Commit Acceptance Criteria

A commit is eligible for submission only when:

- Required pre-commit checks pass.
- Relevant tests and type checks pass or are explicitly delegated to required CI gates.
- Automatic fixes have been reviewed.
- No unrelated changes are staged.
- No validation bypass has occurred.

---

## 13. CI/CD Quality Gates

### 13.1 Independent Validation

CI MUST independently enforce required repository checks before protected-branch merging.

Recommended checks include:

- Python linting and formatting.
- Python type checking.
- TypeScript linting and formatting.
- TypeScript type checking.
- Automated tests.
- Build verification.
- Security checks where applicable.

### 13.2 Merge Protection

Required CI checks SHOULD be configured as branch protection or repository rules.

Agents MUST NOT bypass required CI checks to merge changes.

### 13.3 Validation Scope

During development, agents SHOULD run targeted checks for affected files or modules.

Before merging, CI MUST execute the complete required validation scope for the affected project or repository.

### 13.4 Failed CI Handling

When CI fails:

1. Identify the failing job.
2. Retrieve relevant diagnostics.
3. Determine whether the failure is caused by the proposed changes.
4. Apply appropriate corrections.
5. Rerun required validation.
6. Merge only after required checks pass.

Infrastructure failures MUST be distinguished from code failures.

---

## 14. Repository Hygiene and Change Scope

Agents MUST:

- Keep modifications focused.
- Preserve unrelated user changes.
- Avoid committing caches and temporary reports.
- Respect `.gitignore`.
- Avoid committing secrets.
- Review diffs before committing.
- Avoid unnecessary generated files.
- Preserve existing project structure unless changes are justified.
- Avoid destructive Git operations without authorization.

Agents MUST NOT reset, discard, or overwrite unrelated work.

---

## 15. Completion and Acceptance Criteria

A coding task may be reported as successfully complete only when:

- Requested functionality is implemented.
- Relevant behavior is preserved.
- Code follows applicable repository standards.
- Unnecessary comments are minimized.
- Meaningful documentation is preserved.
- Required lint checks pass.
- Required formatting checks pass.
- Required type checks pass.
- Required tests pass.
- Required pre-commit validation passes when a commit is created.
- Required CI checks pass before merging.
- No known critical security issue has been introduced.
- The final report accurately describes validation results.

If required validation cannot be completed, the agent MUST report the task as blocked or incomplete and identify the reason.

Agents MUST NOT fabricate successful validation results.

---

## 16. Engineering Priorities

When requirements conflict, agents MUST prioritize:

1. Security and correctness.
2. Data integrity.
3. Required functionality.
4. Preservation of existing behavior.
5. Maintainability and readability.
6. Type safety.
7. Automated validation.
8. Testability.
9. Repository consistency.
10. Minimal meaningful documentation.
11. Performance where relevant.
12. Simplicity.

**Final Principle**

Write code that explains what it does.

Use comments to explain why.

Use linting and type checking to detect mechanical defects.

Use tests to verify behavior.

Use Git pre-commit hooks to catch issues early.

Use CI/CD to enforce merge quality.

Use agent review to evaluate architectural and business correctness.

Never substitute successful linting for functional correctness.
