// Command esm-outcome-difftest reports what the Go binding makes of a
// document, for the seeded differential tests (scripts/difftest/README.md).
//
// Each stdin line is a JSON object whose `path` names a document. Each stdout
// line holds the structural `findings`, the `saved` form, and
// `<stage>_error` for a stage that refused the document.
package main

import (
	"bufio"
	"encoding/json"
	"fmt"
	"os"

	"github.com/EarthSciML/EarthSciAST/pkg/earthsci-ast-go/pkg/esm"
)

type finding struct {
	Code    string         `json:"code"`
	Path    string         `json:"path"`
	Details map[string]any `json:"details"`
}

func outcome(path string) map[string]any {
	answer := map[string]any{}
	stage := func(name string, run func() error) bool {
		err := run()
		if err != nil {
			answer[name+"_error"] = err.Error()
		}
		return err == nil
	}

	var file *esm.ESMFile
	if !stage("load", func() (err error) { file, err = esm.LoadPath(path); return err }) {
		return answer
	}
	stage("validate", func() error {
		findings := []finding{}
		for _, e := range esm.Validate(file).StructuralErrors {
			findings = append(findings, finding{e.Code, e.Path, e.Details})
		}
		answer["findings"] = findings
		return nil
	})
	stage("flatten", func() error { _, err := esm.Flatten(file); return err })
	stage("save", func() error {
		saved, err := esm.ToJSONCompact(file)
		if err == nil {
			answer["saved"] = json.RawMessage(saved)
		}
		return err
	})
	return answer
}

func main() {
	scanner := bufio.NewScanner(os.Stdin)
	scanner.Buffer(make([]byte, 1<<20), 1<<30)
	encoder := json.NewEncoder(os.Stdout)
	for scanner.Scan() {
		var request struct {
			Path string `json:"path"`
		}
		err := json.Unmarshal(scanner.Bytes(), &request)
		if err == nil {
			err = encoder.Encode(outcome(request.Path))
		}
		if err != nil {
			fmt.Fprintln(os.Stderr, err)
			os.Exit(1)
		}
	}
	if err := scanner.Err(); err != nil {
		fmt.Fprintln(os.Stderr, err)
		os.Exit(1)
	}
}
