# Makefile for RepoQuiver

BINARY  := repoquiver
PKG     := ./cmd/repoquiver
VERSION ?= $(shell git describe --tags --always --dirty 2>/dev/null || echo dev)
LDFLAGS := -s -w -X main.version=$(VERSION)

.PHONY: all build test race vet check web-test web-build clean install windows macos linux

all: windows macos linux

## build: build for the current platform
build:
	go build -ldflags="$(LDFLAGS)" -o $(BINARY) $(PKG)

## test: run all Go tests
test:
	go test ./...

## race: run all Go tests with the race detector
race:
	go test -race ./...

## vet: run go vet
vet:
	go vet ./...

## check: everything Go CI runs
check: vet test race

## web-test: typecheck and run Node.js engine/parser unit tests
web-test:
	npm run lint && npm test

## web-build: build the interactive web workbench bundle
web-build:
	npm run build

## install: install into $GOBIN (or $GOPATH/bin)
install:
	go install -ldflags="$(LDFLAGS)" $(PKG)

windows:
	GOOS=windows GOARCH=amd64 go build -ldflags="$(LDFLAGS)" -o dist/$(BINARY)-$(VERSION)-windows-amd64.exe $(PKG)
	GOOS=windows GOARCH=arm64 go build -ldflags="$(LDFLAGS)" -o dist/$(BINARY)-$(VERSION)-windows-arm64.exe $(PKG)

macos:
	GOOS=darwin GOARCH=amd64 go build -ldflags="$(LDFLAGS)" -o dist/$(BINARY)-$(VERSION)-darwin-amd64 $(PKG)
	GOOS=darwin GOARCH=arm64 go build -ldflags="$(LDFLAGS)" -o dist/$(BINARY)-$(VERSION)-darwin-arm64 $(PKG)

linux:
	GOOS=linux GOARCH=amd64 go build -ldflags="$(LDFLAGS)" -o dist/$(BINARY)-$(VERSION)-linux-amd64 $(PKG)
	GOOS=linux GOARCH=arm64 go build -ldflags="$(LDFLAGS)" -o dist/$(BINARY)-$(VERSION)-linux-arm64 $(PKG)

clean:
	rm -rf dist/ $(BINARY) $(BINARY).exe
