---
name: lang-python
description: Python engineering reference for any agent - official documentation links (Python docs, PEPs, typing, packaging, asyncio), toolchain detection, verification commands, and review and security checklists. Use when writing, reviewing, testing or refactoring Python code, pyproject.toml or Python tests, whether or not the the-pythonist agent is active.
category: dev-engineering
tags: [python, language]
metadata:
  companion-agent: the-pythonist
---

# Python engineering reference

Companion skill to the `the-pythonist` agent. The agent holds the persona,
paradigm priorities and workflow; this skill gives **any** agent the sources and
checks needed to do Python work correctly.

## 1. Consult official sources first

Fetch the page that matches the task before writing or reviewing code. Cite it
when it drives a non-obvious decision.

| Topic | Official source |
|---|---|
| Language and standard library | <https://docs.python.org/3/> |
| What's new per version | <https://docs.python.org/3/whatsnew/index.html> |
| Supported Python versions | <https://devguide.python.org/versions/> |
| Style | PEP 8 <https://peps.python.org/pep-0008/> |
| Docstrings | PEP 257 <https://peps.python.org/pep-0257/> |
| Typing guidance and spec | <https://typing.python.org/en/latest/> |
| All PEPs | <https://peps.python.org/> |
| Packaging | <https://packaging.python.org/en/latest/> |
| `pyproject.toml` specification | <https://packaging.python.org/en/latest/specifications/pyproject-toml/> |
| asyncio | <https://docs.python.org/3/library/asyncio.html> |
| Standard library security notes | <https://docs.python.org/3/library/security_warnings.html> |
| pytest | <https://docs.pytest.org/en/stable/> |
| Ruff | <https://docs.astral.sh/ruff/> |
| mypy / Pyright | <https://mypy.readthedocs.io/> / <https://microsoft.github.io/pyright/> |
| uv | <https://docs.astral.sh/uv/> |
| Hypothesis | <https://hypothesis.readthedocs.io/> |
| Design patterns (Python examples) | <https://refactoring.guru/design-patterns/python> |
| Refactoring techniques | <https://refactoring.guru/refactoring/techniques> |

## 2. Detect the toolchain before changing anything

| If the repo has | Use |
|---|---|
| `requires-python` in `pyproject.toml` | That minimum version for syntax and typing features |
| `uv.lock` | `uv sync`, `uv run <tool>` |
| `poetry.lock` | `poetry install`, `poetry run <tool>` |
| `requirements*.txt` only | the project's virtualenv and `pip` |
| `[tool.ruff]` or `ruff.toml` | Ruff for format and lint |
| `[tool.black]`, `.flake8`, `isort` config | those tools, not Ruff |
| `mypy.ini`, `[tool.mypy]` | mypy with the configured strictness |
| `pyrightconfig.json`, `[tool.pyright]` | Pyright |
| `pytest.ini`, `[tool.pytest.ini_options]`, `conftest.py` | pytest and its fixtures |
| `tox.ini` / `noxfile.py` | run checks through tox or nox |

Never switch tools or add a new one unless the task asks for it.

## 3. Verify

Run what the repo is configured for, in this order, and report the results:

```text
ruff format --check .        # or black --check .
ruff check .                 # or flake8
mypy .                       # or pyright
pytest -q                    # add -x for fast failure while iterating
pip-audit                    # when dependency changes are involved
python -m build              # when packaging metadata changed
```

## 4. Review checklist

- Code targets the repo's minimum Python version; no newer syntax.
- Public functions, classes and modules have type hints and PEP 257 docstrings.
- `try` blocks are narrow and catch specific exceptions; context kept with `raise ... from ...`.
- No hidden global state; dependencies passed in; side effects at the edges.
- `pathlib`, context managers and `dataclass`/`TypedDict`/`Protocol` used where they clarify contracts.
- Async code uses `TaskGroup`/`timeout` where available, never blocks the loop, and propagates cancellation.
- Tests cover success, failure and boundaries; no real sleeps or network in unit tests.

## 5. Security checklist

- No `eval`/`exec`, no unpickling untrusted data, `yaml.safe_load` for untrusted YAML.
- `subprocess` with argument lists; no `shell=True` without a documented reason.
- Parameterized SQL; validated input at every boundary.
- Secrets only from environment or a secret store; never logged.
- Dependencies pinned and audited.
