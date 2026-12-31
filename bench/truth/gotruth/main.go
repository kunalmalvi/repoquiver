// Ground truth call graph for a Go repository with go/types (stdlib only).
// External (non-stdlib, non-module) imports are stubbed with empty packages;
// calls whose callee go/types cannot resolve are reported as "unknown".
//
//	gotruth <repo> > truth.json
package main

import (
	"encoding/json"
	"go/ast"
	"go/build"
	"go/importer"
	"go/parser"
	"go/token"
	"go/types"
	"io/fs"
	"os"
	"path"
	"path/filepath"
	"slices"
	"sort"
	"strings"
)

type Unit struct {
	ID     int    `json:"id"`
	File   string `json:"file"`
	Line   int    `json:"line"`
	Start  int    `json:"start"`
	End    int    `json:"end"`
	Name   string `json:"name"`
	Parent string `json:"parent"`
	Kind   string `json:"kind"`
}

type Edge struct {
	T int    `json:"t"`
	C int    `json:"c"`
	F string `json:"f"`
	L int    `json:"l"`
	K string `json:"k"`
	D bool   `json:"d"`
	X bool   `json:"x,omitempty"` // dispatch through an interface from outside the module
}

type Unknown struct {
	Name string `json:"name"`
	C    int    `json:"c"`
	F    string `json:"f"`
	L    int    `json:"l"`
}

type dirPkg struct {
	path            string // import path
	dir             string
	base, test, ext []*ast.File
}

var (
	fset     = token.NewFileSet()
	root     string
	pkgs     = map[string]*dirPkg{}
	checked  = map[string]*types.Package{}
	std      types.Importer
	stubs    = map[string]*types.Package{}
	errCount int
	errSample []string
)

type imp struct{}

func (imp) Import(p string) (*types.Package, error) {
	if p == "unsafe" {
		return types.Unsafe, nil
	}
	if d, ok := pkgs[p]; ok {
		return checkBase(d), nil
	}
	first := strings.Split(p, "/")[0]
	if !strings.Contains(first, ".") {
		if pk, err := std.Import(p); err == nil {
			return pk, nil
		}
	}
	if s, ok := stubs[p]; ok {
		return s, nil
	}
	parts := strings.Split(p, "/")
	name := parts[len(parts)-1]
	if len(parts) > 1 && len(name) > 1 && name[0] == 'v' && strings.Trim(name[1:], "0123456789") == "" {
		name = parts[len(parts)-2]
	}
	if i := strings.Index(name, ".v"); i > 0 {
		name = name[:i]
	}
	name = strings.TrimPrefix(name, "go-")
	name = strings.ReplaceAll(name, "-", "")
	s := types.NewPackage(p, name)
	s.MarkComplete()
	stubs[p] = s
	return s, nil
}

func conf() *types.Config {
	return &types.Config{Importer: imp{}, Error: func(err error) {
		errCount++
		if len(errSample) < 15 || (os.Getenv("ALLERRS") != "" && !strings.Contains(err.Error(), "undefined")) {
			errSample = append(errSample, err.Error())
		}
	}}
}

func newInfo() *types.Info {
	return &types.Info{
		Types:      map[ast.Expr]types.TypeAndValue{},
		Uses:       map[*ast.Ident]types.Object{},
		Defs:       map[*ast.Ident]types.Object{},
		Selections: map[*ast.SelectorExpr]*types.Selection{},
	}
}

var baseInfo = map[string]*types.Info{}

func checkBase(d *dirPkg) *types.Package {
	if p, ok := checked[d.path]; ok {
		return p
	}
	checked[d.path] = types.NewPackage(d.path, "cycle")
	info := newInfo()
	p, _ := conf().Check(d.path, fset, d.base, info)
	checked[d.path] = p
	baseInfo[d.path] = info
	return p
}

func rel(pos token.Pos) (string, int, int) {
	p := fset.Position(pos)
	r, _ := filepath.Rel(root, p.Filename)
	return filepath.ToSlash(r), p.Line, p.Column
}

type key struct {
	f    string
	l, c int
}

func main() {
	root, _ = filepath.Abs(os.Args[1])
	std = importer.ForCompiler(fset, "source", nil)

	modules := map[string]string{} // dir -> module path
	var goDirs []string
	seen := map[string]bool{}
	filepath.WalkDir(root, func(p string, d fs.DirEntry, err error) error {
		if d.IsDir() {
			n := d.Name()
			if p != root && (n == "vendor" || n == "testdata" || strings.HasPrefix(n, ".")) {
				return filepath.SkipDir
			}
			return nil
		}
		if d.Name() == "go.mod" {
			b, _ := os.ReadFile(p)
			for _, l := range strings.Split(string(b), "\n") {
				if strings.HasPrefix(l, "module ") {
					modules[filepath.Dir(p)] = strings.TrimSpace(strings.TrimPrefix(l, "module "))
				}
			}
		}
		if strings.HasSuffix(p, ".go") && !seen[filepath.Dir(p)] {
			seen[filepath.Dir(p)] = true
			goDirs = append(goDirs, filepath.Dir(p))
		}
		return nil
	})
	ctx := build.Default
	ctx.GOOS, ctx.GOARCH, ctx.CgoEnabled = "linux", "amd64", true

	var analyzed []string
	var skipped []string
	var order []string
	for _, dir := range goDirs {
		mdir := dir
		for modules[mdir] == "" && mdir != root {
			mdir = filepath.Dir(mdir)
		}
		r, _ := filepath.Rel(mdir, dir)
		ip := path.Join(modules[mdir], filepath.ToSlash(r))
		d := &dirPkg{path: ip, dir: dir}
		entries, _ := os.ReadDir(dir)
		for _, e := range entries {
			if e.IsDir() || !strings.HasSuffix(e.Name(), ".go") {
				continue
			}
			full := filepath.Join(dir, e.Name())
			rp, _ := filepath.Rel(root, full)
			if ok, _ := ctx.MatchFile(dir, e.Name()); !ok {
				skipped = append(skipped, filepath.ToSlash(rp))
				continue
			}
			f, err := parser.ParseFile(fset, full, nil, parser.SkipObjectResolution)
			if err != nil {
				skipped = append(skipped, filepath.ToSlash(rp))
				continue
			}
			analyzed = append(analyzed, filepath.ToSlash(rp))
			switch {
			case strings.HasSuffix(e.Name(), "_test.go") && strings.HasSuffix(f.Name.Name, "_test"):
				d.ext = append(d.ext, f)
			case strings.HasSuffix(e.Name(), "_test.go"):
				d.test = append(d.test, f)
			default:
				d.base = append(d.base, f)
			}
		}
		pkgs[ip] = d
		order = append(order, ip)
	}
	sort.Strings(order)

	type checkedSet struct {
		files []*ast.File
		info  *types.Info
	}
	var sets []checkedSet
	var variants []*types.Package
	for _, ip := range order {
		d := pkgs[ip]
		checkBase(d)
	}
	for _, ip := range order {
		d := pkgs[ip]
		if len(d.base) > 0 && len(d.test) == 0 {
			sets = append(sets, checkedSet{d.base, baseInfo[ip]})
		}
		if len(d.test) > 0 {
			info := newInfo()
			all := append(append([]*ast.File{}, d.base...), d.test...)
			tp, _ := conf().Check(ip, fset, all, info)
			variants = append(variants, tp)
			sets = append(sets, checkedSet{all, info})
		}
		if len(d.ext) > 0 {
			info := newInfo()
			xp, _ := conf().Check(ip+"_test", fset, d.ext, info)
			variants = append(variants, xp)
			sets = append(sets, checkedSet{d.ext, info})
		}
	}

	// Units: every function declaration with a body.
	var units []Unit
	unitAt := map[key]int{} // position of the name -> unit id
	type span struct{ s, e, id int }
	spans := map[string][]span{}
	seenFile := map[*ast.File]bool{}
	var files []*ast.File
	for _, s := range sets {
		for _, f := range s.files {
			if seenFile[f] {
				continue
			}
			seenFile[f] = true
			files = append(files, f)
			for _, decl := range f.Decls {
				fd, ok := decl.(*ast.FuncDecl)
				if !ok || fd.Body == nil {
					continue
				}
				file, line, col := rel(fd.Name.Pos())
				_, start, _ := rel(fd.Pos())
				_, end, _ := rel(fd.End())
				parent, kind := "", "func"
				if fd.Recv != nil && len(fd.Recv.List) > 0 {
					kind = "method"
					t := fd.Recv.List[0].Type
					for {
						switch x := t.(type) {
						case *ast.StarExpr:
							t = x.X
							continue
						case *ast.IndexExpr:
							t = x.X
							continue
						case *ast.IndexListExpr:
							t = x.X
							continue
						case *ast.ParenExpr:
							t = x.X
							continue
						}
						break
					}
					if id, ok := t.(*ast.Ident); ok {
						parent = id.Name
					}
				}
				id := len(units)
				units = append(units, Unit{id, file, line, start, end, fd.Name.Name, parent, kind})
				unitAt[key{file, line, col}] = id
				spans[file] = append(spans[file], span{start, end, id})
			}
		}
	}
	enclosing := func(file string, line int) int {
		best, size := -1, 1<<30
		for _, s := range spans[file] {
			if s.s <= line && line <= s.e && s.e-s.s < size {
				best, size = s.id, s.e-s.s
			}
		}
		return best
	}

	// Named types declared in the module, for interface dispatch.
	var named []*types.Named
	for _, ip := range order {
		variants = append(variants, checked[ip])
	}
	for _, p := range variants {
		if p == nil || p.Scope() == nil {
			continue
		}
		for _, n := range p.Scope().Names() {
			if tn, ok := p.Scope().Lookup(n).(*types.TypeName); ok && !tn.IsAlias() {
				if nt, ok := tn.Type().(*types.Named); ok && !types.IsInterface(nt) {
					named = append(named, nt)
				}
			}
		}
	}
	implCache := map[*types.Func][]int{}
	implementers := func(m *types.Func) []int {
		if v, ok := implCache[m]; ok {
			return v
		}
		var out []int
		recv := m.Type().(*types.Signature).Recv()
		iface, ok := recv.Type().Underlying().(*types.Interface)
		if ok {
			for _, nt := range named {
				if nt.TypeParams().Len() > 0 {
					continue
				}
				var t types.Type = nt
				if !types.Implements(t, iface) {
					t = types.NewPointer(nt)
					if !types.Implements(t, iface) {
						continue
					}
				}
				obj, _, _ := types.LookupFieldOrMethod(t, false, m.Pkg(), m.Name())
				if fn, ok := obj.(*types.Func); ok {
					f, l, c := rel(fn.Origin().Pos())
					if id, ok := unitAt[key{f, l, c}]; ok && !slices.Contains(out, id) {
						out = append(out, id)
					}
				}
			}
		}
		implCache[m] = out
		return out
	}

	edges := map[Edge]bool{}
	unknown := map[Unknown]bool{}
	done := map[*ast.Ident]bool{}
	// The test variant of a package comes with its own Info; a file is walked
	// once, with the first Info that covers it.
	walked := map[*ast.File]bool{}
	for _, s := range sets {
		info := s.info
		for _, f := range s.files {
			if walked[f] {
				continue
			}
			walked[f] = true
			addUse := func(id *ast.Ident, kind string) {
				if done[id] {
					return
				}
				done[id] = true
				file, line, _ := rel(id.Pos())
				obj := info.Uses[id]
				fn, ok := obj.(*types.Func)
				if !ok {
					return
				}
				fn = fn.Origin()
				caller := enclosing(file, line)
				sig := fn.Type().(*types.Signature)
				if sig.Recv() != nil && types.IsInterface(sig.Recv().Type()) {
					for _, t := range implementers(fn) {
						ext := fn.Pkg() == nil || pkgs[strings.TrimSuffix(fn.Pkg().Path(), "_test")] == nil
						edges[Edge{t, caller, file, line, kind, true, ext}] = true
					}
					return
				}
				if !fn.Pos().IsValid() {
					return
				}
				df, dl, dc := rel(fn.Pos())
				if t, ok := unitAt[key{df, dl, dc}]; ok {
					edges[Edge{t, caller, file, line, kind, false, false}] = true
				}
			}
			ast.Inspect(f, func(n ast.Node) bool {
				call, ok := n.(*ast.CallExpr)
				if !ok {
					return true
				}
				fun := ast.Unparen(call.Fun)
				switch x := fun.(type) {
				case *ast.IndexExpr:
					fun = x.X
				case *ast.IndexListExpr:
					fun = x.X
				}
				var id *ast.Ident
				switch x := fun.(type) {
				case *ast.Ident:
					id = x
				case *ast.SelectorExpr:
					id = x.Sel
				}
				if id == nil {
					return true
				}
				if info.Uses[id] == nil && info.Defs[id] == nil {
					// pkg.F on a stubbed import is external, not unresolved.
					if sel, ok := fun.(*ast.SelectorExpr); ok {
						if x, ok := sel.X.(*ast.Ident); ok {
							if _, isPkg := info.Uses[x].(*types.PkgName); isPkg {
								return true
							}
						}
					}
					file, line, _ := rel(id.Pos())
					unknown[Unknown{id.Name, enclosing(file, line), file, line}] = true
					return true
				}
				addUse(id, "call")
				return true
			})
			ast.Inspect(f, func(n ast.Node) bool {
				if id, ok := n.(*ast.Ident); ok && info.Uses[id] != nil {
					addUse(id, "ref")
				}
				return true
			})
		}
	}
	var el []Edge
	for e := range edges {
		el = append(el, e)
	}
	sort.Slice(el, func(i, j int) bool {
		a, b := el[i], el[j]
		if a.T != b.T {
			return a.T < b.T
		}
		if a.F != b.F {
			return a.F < b.F
		}
		return a.L < b.L
	})
	var ul []Unknown
	for u := range unknown {
		ul = append(ul, u)
	}
	sort.Strings(analyzed)
	json.NewEncoder(os.Stdout).Encode(map[string]any{
		"lang": "go", "files": analyzed, "skipped": skipped, "units": units,
		"calls": el, "unknown": ul,
		"stats": map[string]any{"type_errors": errCount, "error_sample": errSample, "stubbed_imports": len(stubs)},
	})
}
