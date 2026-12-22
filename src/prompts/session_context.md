{{if .Project}}Working directory: {{.Project}}.{{end}}{{if .Rules}}

Rules for this project, from {{.RulesName}} at its root:
{{.Rules}}{{end}}{{if .Memory}}

Notes the user saved:
{{range .Memory}}- {{.}}
{{end}}{{end}}
