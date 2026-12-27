package parser

import "testing"

func TestGenericParserFindsDeclarations(t *testing.T) {
	cases := []struct{ lang, path, source, want string }{
		{"c", "s.c", "static char *get_name(int id) {\n    return 0;\n}\n\nstruct node *make_node(int v) {\n    return 0;\n}\n\n" +
			"struct node {\n    int v;\n};\nint proto(int a);\n",
			"get_name:1-3 make_node:5-7 node:9-11"},
		{"cpp", "w.cpp", "void Widget::render(int x) {\n    draw(x);\n}\nint Widget::size() const {\n    return 1;\n}\n" +
			"Widget::Widget(int n = 0) {\n}\nclass A {\n    int get() const { return 1; }\n};\n",
			"Widget.render:1-3 Widget.size:4-6 Widget.Widget:7-8 A:9-11 A.get:10-10"},
		{"cpp", "e.hpp", "class API_EXPORT Foo : public Bar {\n    void run() {}\n};\n", "Foo:1-3 Foo.run:2-2"},
		{"java", "J.java", "public class J {\n    @Override public String toString() {\n        return \"J\";\n    }\n}\n",
			"J:1-5 J.toString:2-4"},
		{"kt", "K.kt", "object Registry {\n    fun register(x: Int) {}\n}\n", "Registry:1-3 Registry.register:2-2"},
		{"swift", "S.swift", "extension String {\n    func shout() -> String { return self }\n}\n", "String:1-3 String.shout:2-2"},
	}
	for _, c := range cases {
		if got := outline(t, NewGenericParser(c.lang, nil), c.path, c.source); got != c.want {
			t.Errorf("%s: got  %s\nwant %s", c.path, got, c.want)
		}
	}
}
