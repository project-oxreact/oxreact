---
tags: [oxreact-migrate]
max_turns: 120
timeout_seconds: 3600
allowed_tools: [Read, Glob, Grep, Skill, Write, Edit, Bash]
---

I've got a small notes app in Next.js (app router, a server action for adding notes, an API route). I'm curious whether it could ship as an Oxreact native app instead. Can you check, migrate it on a branch if it makes sense, and tell me honestly how close to the web version it gets?

Input files: the quicknotes project (package.json, app/, components/, lib/, data/, middleware.ts)
