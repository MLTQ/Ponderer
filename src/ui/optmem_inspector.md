# optmem_inspector.rs

## Purpose
Renders the interactive OptMem Episodic Tree & Self-Model Inspector inside Ponderer's `Mind` workspace.

## Architecture
- Displays the active `O(log N)` OptMem wake frontier, uncompressed tail notes, and full binary summary tree.
- Supports one-click `Zoom` (drilling down into left/right child summaries or raw notes), `Recall` (hybrid FTS5 + regex search), `Add note`, `Nap (Consolidate)`, and `Forget` (rebuilding weak summaries without losing raw history).
- Includes an editable `Self-Model` card persisted to `PUT /v1/memory/self-model`.
