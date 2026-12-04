---
name: lang-typescript
description: TypeScript, React and Next.js engineering reference for any agent - official documentation links (TypeScript handbook and tsconfig, Next.js, React, Node.js, MDN, ECMAScript), toolchain detection, verification commands, review and security checklists, and Next.js App Router code patterns. Use when writing, reviewing, testing or refactoring TypeScript, JavaScript, React or Next.js code, tsconfig.json or package.json, whether or not the next-js-expert agent is active.
category: dev-engineering
tags: [typescript, javascript, react, nextjs, language]
metadata:
  companion-agent: next-js-expert
---

# TypeScript, React and Next.js engineering reference

Companion skill to the `next-js-expert` agent. The agent holds the persona,
paradigm priorities and workflow; this skill gives **any** agent the sources and
checks needed to do TypeScript and Next.js work correctly.

## 1. Consult official sources first

Next.js and React change quickly. Check the version in `package.json` and read
the docs for that version before using an API.

| Topic | Official source |
|---|---|
| TypeScript handbook | <https://www.typescriptlang.org/docs/handbook/intro.html> |
| `tsconfig.json` reference | <https://www.typescriptlang.org/tsconfig/> |
| TypeScript release notes | <https://www.typescriptlang.org/docs/handbook/release-notes/overview.html> |
| Next.js (App Router) | <https://nextjs.org/docs/app> |
| Next.js upgrade guides | <https://nextjs.org/docs/app/guides/upgrading> |
| Next.js security guidance (data security) | <https://nextjs.org/docs/app/guides/data-security> |
| React API reference | <https://react.dev/reference/react> |
| React Server Components and directives | <https://react.dev/reference/rsc/server-components> |
| Node.js API | <https://nodejs.org/docs/latest/api/> |
| Node.js release schedule | <https://nodejs.org/en/about/previous-releases> |
| Web platform APIs | <https://developer.mozilla.org/en-US/docs/Web> |
| ECMAScript specification | <https://tc39.es/ecma262/> |
| typescript-eslint | <https://typescript-eslint.io/> |
| ESLint | <https://eslint.org/docs/latest/> |
| Vitest / Jest | <https://vitest.dev/guide/> / <https://jestjs.io/docs/getting-started> |
| Playwright | <https://playwright.dev/docs/intro> |
| OWASP Cheat Sheet Series | <https://cheatsheetseries.owasp.org/> |
| Design patterns (TypeScript examples) | <https://refactoring.guru/design-patterns/typescript> |
| Refactoring techniques | <https://refactoring.guru/refactoring/techniques> |

## 2. Detect the toolchain before changing anything

| If the repo has | Use |
|---|---|
| `pnpm-lock.yaml` / `yarn.lock` / `bun.lock` / `package-lock.json` | That package manager only |
| `engines.node` or `.nvmrc` / `.node-version` | That Node.js version |
| `typescript` version in `package.json` | That compiler's features as the ceiling |
| `strict` and other flags in `tsconfig.json` | Respect them; never loosen to make code compile |
| `next` version in `package.json` | Docs and conventions for that major version |
| `eslint.config.*` / `.eslintrc*` | ESLint with that configuration |
| `biome.json` | Biome instead of ESLint and Prettier |
| `.prettierrc*` | Prettier |
| `vitest.config.*` / `jest.config.*` / `playwright.config.*` | That test runner |
| `turbo.json` / `nx.json` / workspaces | Run tasks through the monorepo tool |

Never switch tools or add a new one unless the task asks for it.

## 3. Verify

Use the repo's scripts (`npm run <script>` or the detected package manager) when
they exist; otherwise:

```text
tsc --noEmit
eslint .                     # or biome check .
prettier --check .           # when Prettier is configured
vitest run                   # or jest, or the repo's test script
playwright test              # when end-to-end tests exist
next build                   # catches server/client boundary and route errors
npm audit                    # or pnpm audit / yarn npm audit, when dependencies changed
```

## 4. Review checklist

- No `any`; `unknown` plus narrowing at boundaries; no non-null assertions without a reason.
- External input (request bodies, params, env, third-party responses) validated at runtime, not only typed.
- Discriminated unions and exhaustive `switch` with a `never` check for state and results.
- Server Components by default; `"use client"` only where interactivity requires it, as low in the tree as possible.
- No secrets or server-only modules imported into client code; `server-only` used where available.
- Data fetching, caching and revalidation follow the docs for the installed Next.js version.
- Promises always awaited or deliberately handled; no floating promises; `AbortSignal` passed through.
- Tests cover success, failure and boundaries; accessibility checked for UI changes.

## 5. Security checklist

- Server Actions and Route Handlers authenticate and authorize every call; they are public endpoints.
- No `dangerouslySetInnerHTML` with untrusted content; output encoding relies on React.
- Parameterized queries through the data layer; no string-built SQL.
- Security headers and CSP configured for the app; cookies `HttpOnly`, `Secure`, `SameSite`.
- Only `NEXT_PUBLIC_*` variables reach the browser, and none of them are secrets.
- Dependencies pinned through the lockfile and audited.

## 6. Next.js code patterns

[`references/nextjs-patterns.md`](references/nextjs-patterns.md) holds worked
App Router examples (Server and Client Components, async params, Server Actions,
metadata, Route Handlers, request interception, `use cache`, cache APIs, View
Transitions). Read it when you need a concrete starting point, and check each
API against the docs for the installed version before copying.
