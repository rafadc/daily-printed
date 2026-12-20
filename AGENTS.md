# Daily Printed — notes for agents

This repository is **public** (open source, MIT/Apache-2.0). Everything committed here is meant to be read by anyone.

- Never commit secrets: API keys, tokens, passwords, personal emails, home addresses, printer IPs, or real config files. Use environment variables or the local data dir (ignored by git) and commit only `*.example` configs with placeholders.
- No personal or private data in code, fixtures, tests, screenshots or docs. Use fake locations/names in examples.
- Write code, docs and commit messages for outside contributors: English, clear README/CONTRIBUTING, no references to private infrastructure.
- Before committing, check the diff for anything that should not be public.
- All code, comments, docs, commit messages and UI text in this project are in English.
- Domain concepts are defined in `knowledge/`, in OKF. Read them before naming things. Use the concept names in new code and docs, and add or update a concept file when a new domain term appears.
