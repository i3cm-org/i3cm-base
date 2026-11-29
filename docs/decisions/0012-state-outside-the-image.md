# 0012 — State lives outside the image

- Status: accepted
- Date: 2026-11-28

## Context

Images are replaced on every upgrade. Installed modules, keys, files and settings must survive that.

## Decision

1. The image carries no state: installed modules, trusted keys and the file store live on volumes, settings in the environment.
2. Containers run as an unprivileged user and offer a health check.

## Alternatives considered

- **Modules baked into images:** every module installation would need a new image.

## Consequences

Upgrades replace the image and keep the volumes. Operators back up the database and the volumes together.
