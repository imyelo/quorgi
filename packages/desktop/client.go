package main

import (
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"os"
	"os/exec"
	"path/filepath"
	"strings"
	"time"

	"github.com/egoist/mygo"
)

type accountSnapshot struct {
	Account    string         `json:"account"`
	Provider   string         `json:"provider"`
	Plan       string         `json:"plan"`
	Status     string         `json:"status"`
	Stale      bool           `json:"stale"`
	ObservedAt *time.Time     `json:"observed_at"`
	SourceTime *time.Time     `json:"source_time"`
	AgeSecs    *uint64        `json:"age_secs"`
	Unlimited  bool           `json:"unlimited"`
	Windows    []usageWindow  `json:"windows"`
	Balances   []amount       `json:"balances"`
	ResetCards *resetCards    `json:"reset_cards"`
	Error      *snapshotError `json:"error"`
}

type snapshotError struct {
	Message string `json:"message"`
}

type usageWindow struct {
	Name             string     `json:"name"`
	ID               string     `json:"id"`
	Kind             string     `json:"kind"`
	Primary          bool       `json:"primary"`
	DurationSecs     *uint64    `json:"duration_secs"`
	Anchor           *string    `json:"anchor"`
	StartsAt         *time.Time `json:"starts_at"`
	Used             *amount    `json:"used"`
	Limit            *amount    `json:"limit"`
	Remaining        *amount    `json:"remaining"`
	RemainingPercent *float64   `json:"remaining_percent"`
	UsedPercent      *float64   `json:"used_percent"`
	ResetsAt         *time.Time `json:"resets_at"`
	ExpiresAt        *time.Time `json:"expires_at"`
}

type amount struct {
	Value float64
	Unit  string
}

func (a *amount) UnmarshalJSON(data []byte) error {
	var wire struct {
		Value float64         `json:"value"`
		Unit  json.RawMessage `json:"unit"`
	}
	if err := json.Unmarshal(data, &wire); err != nil {
		return err
	}
	var unit string
	if err := json.Unmarshal(wire.Unit, &unit); err != nil {
		var currency struct {
			USD string `json:"usd"`
		}
		if err := json.Unmarshal(wire.Unit, &currency); err != nil || currency.USD == "" {
			return errors.New("invalid amount unit")
		}
		unit = currency.USD
	}
	if unit == "" {
		return errors.New("missing amount unit")
	}
	a.Value, a.Unit = wire.Value, unit
	return nil
}

type resetCards struct {
	Count uint32      `json:"count"`
	Cards []resetCard `json:"cards"`
}

type resetCard struct {
	ExpiresAt *time.Time `json:"expires_at"`
	Status    string     `json:"status"`
}

// runCLI keeps diagnostics separate from the JSON contract on stdout.
func runCLI(ctx context.Context, args ...string) ([]byte, error) {
	command := exec.CommandContext(ctx, cliBinary(), args...)
	var stdout, stderr bytes.Buffer
	command.Stdout, command.Stderr = &stdout, &stderr
	err := command.Run()
	if ctx.Err() != nil {
		return nil, ctx.Err()
	}
	if err != nil {
		detail := strings.TrimSpace(stderr.String())
		if detail != "" {
			return stdout.Bytes(), fmt.Errorf("%s: %w", detail, err)
		}
		return stdout.Bytes(), fmt.Errorf("quorgi %s: %w", strings.Join(args, " "), err)
	}
	return stdout.Bytes(), nil
}

func cliBinary() string {
	if override := os.Getenv("QUORGI_BIN"); override != "" {
		return override
	}
	if dir, err := mygo.App.Path(mygo.PathResources); err == nil {
		bundled := filepath.Join(dir, "bin", "quorgi")
		if info, err := os.Stat(bundled); err == nil && info.Mode().IsRegular() {
			return bundled
		}
	}
	return "quorgi"
}

func decodeEnvelope(data []byte, expectedVersion int, accounts any) error {
	var envelope struct {
		SchemaVersion int             `json:"schema_version"`
		Accounts      json.RawMessage `json:"accounts"`
	}
	if err := json.Unmarshal(data, &envelope); err != nil {
		return fmt.Errorf("cannot read quorgi JSON: %w", err)
	}
	if envelope.SchemaVersion != expectedVersion {
		return fmt.Errorf("unsupported quorgi schema version %d (expected %d)", envelope.SchemaVersion, expectedVersion)
	}
	if len(envelope.Accounts) == 0 || envelope.Accounts[0] != '[' {
		return errors.New("quorgi JSON has no accounts array")
	}
	if err := json.Unmarshal(envelope.Accounts, accounts); err != nil {
		return fmt.Errorf("cannot read quorgi accounts: %w", err)
	}
	return nil
}

func readAccounts(ctx context.Context) (map[string]string, error) {
	data, err := runCLI(ctx, "accounts", "list", "--json")
	if err != nil {
		return nil, err
	}
	var accounts []struct {
		ID    string `json:"id"`
		Label string `json:"label"`
	}
	if err := decodeEnvelope(data, 1, &accounts); err != nil {
		return nil, err
	}
	labels := make(map[string]string, len(accounts))
	for _, account := range accounts {
		label := account.Label
		if label == "" {
			label = account.ID
		}
		labels[account.ID] = label
	}
	return labels, nil
}

func readUsage(ctx context.Context, command string, cachedOnly bool) ([]accountSnapshot, error) {
	if command != "get" && command != "refresh" {
		return nil, fmt.Errorf("unsupported usage command %q", command)
	}
	if cachedOnly && command != "get" {
		return nil, errors.New("cached-only usage requires get")
	}
	args := []string{command, "--json"}
	if cachedOnly {
		args = append(args, "--cached-only")
	}
	data, runErr := runCLI(ctx, args...)
	var exitError *exec.ExitError
	perAccountFailure := command == "refresh" && errors.As(runErr, &exitError) && exitError.ExitCode() == 1
	if runErr != nil && !perAccountFailure {
		return nil, runErr
	}
	var accounts []accountSnapshot
	if err := decodeEnvelope(data, 4, &accounts); err != nil {
		if runErr != nil {
			return nil, runErr
		}
		return nil, err
	}
	if perAccountFailure {
		for _, account := range accounts {
			if account.Status != "ok" && account.Status != "" {
				return accounts, nil
			}
		}
		return nil, runErr
	}
	return accounts, nil
}
