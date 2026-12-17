.DEFAULT_GOAL := help
PY ?= $(shell [ -x .venv/bin/python ] && echo .venv/bin/python || echo python3)
NPM ?= npm

help:
	@echo "make venv        create .venv and install core + dev deps"
	@echo "make install     install core deps into the current interpreter"
	@echo "make install-all install core + ONNX embedding deps (~340 MB weights on first use)"
	@echo "make init        apply the SQLite schema"
	@echo "make ui          build the React UI into frontend/dist"
	@echo "make dev-ui      run the Vite dev server on :5173 (proxies /api)"
	@echo "make test        run tests"
	@echo "make lint        ruff check"
	@echo "make api         serve the API + built UI on :8000"
	@echo "make seed        seed (KIND=channel|video VALUE=...)"
	@echo "make crawl       crawl (PAGES=50)"
	@echo "make embed       drain the embedding queue"
	@echo "make refresh     poll stale RSS channels once"
	@echo "make refresh-all rehit every recorded channel now"
	@echo "make stats       print counts"
	@echo "make search Q='kant ethics'"
	@echo "make fetch-ort   fetch pinned ONNX Runtime CPU library for this host"
	@echo "make desktop-dev run the Tauri desktop app in dev mode"
	@echo "make desktop-build build Tauri desktop bundles"
	@echo "make desktop-check typecheck frontend + cargo check workspace"

venv:
	python3 -m venv .venv
	.venv/bin/python -m pip install -U pip
	.venv/bin/python -m pip install -e ".[dev]"

install:
	$(PY) -m pip install -e .

install-all:
	$(PY) -m pip install -e ".[embed]"

init:
	$(PY) -m app.cli init-db

ui:
	cd frontend && $(NPM) install --no-fund --no-audit && $(NPM) run build

dev-ui:
	cd frontend && $(NPM) run dev

test:
	$(PY) -m pytest -q

lint:
	$(PY) -m ruff check app tests

api:
	$(PY) -m uvicorn app.api.main:app --host 127.0.0.1 --port 8000

seed:
	$(PY) -m app.cli seed --kind $(or $(KIND),channel) --value $(VALUE)

crawl:
	$(PY) -m app.cli crawl --max-pages $(or $(PAGES),50)

embed:
	$(PY) -m app.cli embed

refresh:
	$(PY) -m app.cli refresh

refresh-all:
	$(PY) -m app.cli refresh --all

stats:
	$(PY) -m app.cli stats

search:
	$(PY) -m app.cli search "$(Q)"

fetch-ort:
	python3 scripts/fetch-ort.py

desktop-dev: fetch-ort
	npx --prefix frontend tauri dev

desktop-build: fetch-ort
	npx --prefix frontend tauri build

desktop-check:
	npm --prefix frontend run typecheck
	cargo check --workspace

.PHONY: help venv install install-all init ui dev-ui test lint api seed crawl embed refresh refresh-all stats search fetch-ort desktop-dev desktop-build desktop-check
