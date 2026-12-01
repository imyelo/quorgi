package main

import (
	"bytes"
	"context"
	"encoding/json"
	"fmt"
	"os"
	"os/exec"
	"strings"
)

type settingsCredential struct {
	Kind string `json:"kind"`
	Name string `json:"name,omitempty"`
}

type settingsAccount struct {
	ID         string             `json:"id"`
	Provider   string             `json:"provider"`
	Label      string             `json:"label"`
	Enabled    bool               `json:"enabled"`
	Credential settingsCredential `json:"credential"`
	Options    map[string]string  `json:"options,omitempty"`
}

type settingsDisplay struct {
	Currency string             `json:"currency,omitempty"`
	Rate     map[string]float64 `json:"rate,omitempty"`
}

type settingsRefresh struct {
	DefaultMinIntervalSecs uint64  `json:"default_min_interval_secs"`
	DefaultTTLSecs         uint64  `json:"default_ttl_secs"`
	MinIntervalSecs        *uint64 `json:"min_interval_secs"`
	TTLSecs                *uint64 `json:"ttl_secs"`
}

type settingsProtection struct {
	Enabled  bool     `json:"enabled"`
	Expect   []string `json:"expect,omitempty"`
	Endpoint string   `json:"endpoint,omitempty"`
}

type settingsDocument struct {
	SchemaVersion int                        `json:"schema_version"`
	Revision      string                     `json:"revision"`
	Accounts      []settingsAccount          `json:"accounts"`
	Display       settingsDisplay            `json:"display"`
	Refresh       map[string]settingsRefresh `json:"refresh"`
	Protection    settingsProtection         `json:"protection"`
}

type settingsCandidate struct {
	Provider, Source, SuggestedID, CoveredBy string
	Credential                               settingsCredential
	Options                                  map[string]string
}

type settingsSource struct {
	Provider, Status, Note string
	Candidates             []settingsCandidate
}

func configDocument(data []byte) (settingsDocument, error) {
	var s settingsDocument
	if err := json.Unmarshal(data, &s); err != nil {
		return s, fmt.Errorf("reading settings: %w", err)
	}
	if s.SchemaVersion != 1 || s.Revision == "" || s.Accounts == nil {
		return s, fmt.Errorf("unsupported settings response (version %d)", s.SchemaVersion)
	}
	return s, nil
}

func readSettings(ctx context.Context) (settingsDocument, error) {
	data, err := runCLI(ctx, "settings", "read")
	if err != nil {
		return settingsDocument{}, err
	}
	return configDocument(data)
}

func writeSettings(ctx context.Context, operation map[string]any) (settingsDocument, error) {
	input, err := json.Marshal(operation)
	if err != nil {
		return settingsDocument{}, err
	}
	cmd := exec.CommandContext(ctx, cliBinary(), "settings", "apply")
	cmd.Stdin = bytes.NewReader(input)
	out, err := commandOutput(ctx, cmd)
	if err != nil {
		return settingsDocument{}, err
	}
	return configDocument(out)
}

func discoverSettingsSources(ctx context.Context, magpieURL string) ([]settingsSource, error) {
	cmd := exec.CommandContext(ctx, cliBinary(), "accounts", "discover", "--json")
	if magpieURL != "" {
		cmd.Env = append(os.Environ(), "QUORGI_MAGPIE_URL="+magpieURL)
	}
	data, err := commandOutput(ctx, cmd)
	if err != nil {
		return nil, err
	}
	var env struct {
		SchemaVersion int `json:"schema_version"`
		Sources       []struct {
			Provider, Status, Note string
			Candidates             []struct {
				Provider, Source string
				SuggestedID      string `json:"suggested_id"`
				CoveredBy        string `json:"covered_by"`
				Credential       struct{ Kind, Source string }
				Options          []struct{ Key, Value string }
			}
		}
	}
	if err := json.Unmarshal(data, &env); err != nil {
		return nil, fmt.Errorf("reading discovered sources: %w", err)
	}
	if env.SchemaVersion != 1 || env.Sources == nil {
		return nil, fmt.Errorf("unsupported discovery response (version %d)", env.SchemaVersion)
	}
	result := make([]settingsSource, 0, len(env.Sources))
	for _, s := range env.Sources {
		src := settingsSource{Provider: s.Provider, Status: s.Status, Note: s.Note}
		for _, v := range s.Candidates {
			options := make(map[string]string, len(v.Options))
			for _, o := range v.Options {
				options[o.Key] = o.Value
			}
			src.Candidates = append(src.Candidates, settingsCandidate{Provider: v.Provider, Source: v.Source, SuggestedID: v.SuggestedID, CoveredBy: v.CoveredBy, Credential: settingsCredential{v.Credential.Kind, v.Credential.Source}, Options: options})
		}
		result = append(result, src)
	}
	return result, nil
}

// CLI diagnostics stay off the JSON stream. Preserve exit status for conflict handling.
func commandOutput(ctx context.Context, cmd *exec.Cmd) ([]byte, error) {
	var out, diagnostics bytes.Buffer
	cmd.Stdout, cmd.Stderr = &out, &diagnostics
	err := cmd.Run()
	if ctx.Err() != nil {
		return nil, ctx.Err()
	}
	if err != nil {
		if message := strings.TrimSpace(diagnostics.String()); message != "" {
			return out.Bytes(), fmt.Errorf("%s: %w", message, err)
		}
		return out.Bytes(), fmt.Errorf("quorgi %s: %w", strings.Join(cmd.Args[1:], " "), err)
	}
	return out.Bytes(), nil
}
