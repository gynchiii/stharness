Find files by name and lines by content.

text: searched inside files, as plain text or a regular expression. A line matches if it contains the text as written or matches the expression.
name: matches the file name, e.g. *.go, or * to list files in a folder or project.
Give either or both to search only matching names; matching is case-insensitive.

path: limits the search to one folder or file; without it the search spans the project. Folders of installed and generated code are skipped and named, unless path is one of them or lies inside one.
limit: maximum matching lines or files to return, default 100 and capped at 200.

A search stops at the limit, after 30 seconds or after scanning 50,000 files; files larger than 2 MB are skipped and the result says so. Lines longer than 2,000 characters are matched on their first 2,000 characters. When output is cut, narrow the search with path, name or pattern.
