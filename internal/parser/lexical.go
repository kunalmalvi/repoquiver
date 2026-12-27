package parser

import (
	"strings"
	"unicode"
	"unicode/utf8"
)

// Lexical helpers shared by the line-based parsers and reference search.

// regexKeywords may be directly followed by a regex literal.
var regexKeywords = map[string]bool{
	"return": true, "typeof": true, "case": true, "throw": true, "yield": true,
	"await": true, "delete": true, "void": true, "in": true, "of": true, "else": true, "do": true,
}

// RegexLiteralEnd returns the index just past the JavaScript regex literal
// that starts at line[start] == '/', or 0 when that slash does not start one.
func RegexLiteralEnd(line string, start int) int {
	if start+1 >= len(line) || line[start+1] == '/' || line[start+1] == '*' {
		return 0
	}
	if before := strings.TrimRight(line[:start], " \t"); before != "" && !regexMayFollow(before, line[start+1]) {
		return 0
	}
	inClass := false
	for index := start + 1; index < len(line); index++ {
		switch line[index] {
		case '\\':
			index++
		case '[':
			inClass = true
		case ']':
			inClass = false
		case '/':
			if !inClass {
				return index + 1
			}
		}
	}
	return 0
}

// regexMayFollow distinguishes a regex from division and from JSX closing tags.
func regexMayFollow(before string, next byte) bool {
	last := before[len(before)-1]
	if next == '>' {
		// `<Foo bar={x} />` is JSX; `replace(/>/g, ...)` is a regex.
		return strings.IndexByte("(,=:", last) >= 0
	}
	if strings.IndexByte("(,=:[!&|?{;+-*%^~", last) >= 0 || strings.HasSuffix(before, "=>") {
		return true
	}
	word := before[strings.LastIndexFunc(before, func(r rune) bool {
		return !unicode.IsLetter(r) && !unicode.IsDigit(r) && r != '_' && r != '$' && r != '.'
	})+1:]
	return regexKeywords[word]
}

// RustCharEnd returns the index just past the char literal that starts at the
// single quote at line[start], or 0 when it starts a lifetime or loop label.
func RustCharEnd(line string, start int) int {
	rest := line[start+1:]
	if strings.HasPrefix(rest, `\`) {
		if len(rest) > 2 {
			if end := strings.IndexByte(rest[2:], '\''); end >= 0 {
				return start + end + 4
			}
		}
		return 0
	}
	_, size := utf8.DecodeRuneInString(rest)
	if size > 0 && size < len(rest) && rest[size] == '\'' {
		return start + size + 2
	}
	return 0
}

// RustRawString reports whether a raw string (r"..", r#".."#, br"..") starts
// at line[start], returning the opener length and the closing delimiter.
func RustRawString(line string, start int) (int, string, bool) {
	index := start
	if index < len(line) && line[index] == 'b' {
		index++
	}
	if index >= len(line) || line[index] != 'r' || (start > 0 && isWordByte(line[start-1])) {
		return 0, "", false
	}
	index++
	hashes := 0
	for index < len(line) && line[index] == '#' {
		index++
		hashes++
	}
	if index >= len(line) || line[index] != '"' {
		return 0, "", false
	}
	return index + 1 - start, `"` + strings.Repeat("#", hashes), true
}

func isWordByte(c byte) bool {
	return c == '_' || c >= '0' && c <= '9' || c >= 'a' && c <= 'z' || c >= 'A' && c <= 'Z' || c >= utf8.RuneSelf
}
