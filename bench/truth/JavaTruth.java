// Ground truth call graph for a Java repository with the javac tree API.
// Attribution goes on past errors (missing test libraries); a call javac
// cannot attribute is reported as "unknown".
//
//   java -cp <dir> JavaTruth <repo> [classpath] > truth.json
import com.sun.source.tree.*;
import com.sun.source.util.*;
import java.io.File;
import java.net.URI;
import java.nio.file.*;
import java.util.*;
import java.util.stream.Collectors;
import javax.lang.model.element.*;
import javax.lang.model.util.Elements;
import javax.tools.*;

public class JavaTruth {
  record Unit(int id, String file, int line, int start, int end, String name, String parent, String kind) {}

  public static void main(String[] args) throws Exception {
    Path root = Paths.get(args[0]).toRealPath();
    List<File> files;
    try (var walk = Files.walk(root)) {
      files = walk.filter(p -> p.toString().endsWith(".java"))
          .filter(p -> !p.getFileName().toString().equals("module-info.java"))
          .filter(p -> !p.toString().contains("/.git/"))
          .sorted().map(Path::toFile).collect(Collectors.toList());
    }
    JavaCompiler compiler = ToolProvider.getSystemJavaCompiler();
    List<String> errors = new ArrayList<>();
    DiagnosticListener<JavaFileObject> diag = d -> {
      if (d.getKind() == Diagnostic.Kind.ERROR) errors.add(String.valueOf(d));
    };
    var fm = compiler.getStandardFileManager(diag, null, null);
    JavacTask task = (JavacTask) compiler.getTask(null, fm, diag,
        List.of("-proc:none", "-classpath", args.length > 1 ? args[1] : "", "-XDshould-stop.at=FLOW",
            "-XDshouldStopPolicyIfError=FLOW", "-Xmaxerrs", "100000", "-implicit:none"),
        null, fm.getJavaFileObjectsFromFiles(files));
    Iterable<? extends CompilationUnitTree> cus = task.parse();
    List<CompilationUnitTree> trees_ = new ArrayList<>();
    cus.forEach(trees_::add);
    task.analyze();
    Trees trees = Trees.instance(task);
    Elements elements = task.getElements();
    SourcePositions pos = trees.getSourcePositions();

    List<Unit> units = new ArrayList<>();
    Map<Element, Integer> unitOf = new HashMap<>();
    Map<Tree, Integer> unitOfTree = new IdentityHashMap<>();
    List<String> analyzed = new ArrayList<>();
    for (var cu : trees_) {
      String file = root.relativize(Paths.get(cu.getSourceFile().toUri())).toString();
      analyzed.add(file);
      CharSequence src = cu.getSourceFile().getCharContent(true);
      new TreePathScanner<Void, String>() {
        @Override public Void visitClass(ClassTree node, String parent) {
          return super.visitClass(node, node.getSimpleName().toString());
        }
        @Override public Void visitMethod(MethodTree node, String parent) {
          String name = node.getName().toString();
          if (node.getBody() != null && !name.equals("<init>")) {
            long s = pos.getStartPosition(cu, node), e = pos.getEndPosition(cu, node);
            long b = pos.getStartPosition(cu, node.getBody());
            var m = java.util.regex.Pattern.compile("\\b" + java.util.regex.Pattern.quote(name) + "\\s*\\(")
                .matcher(src.subSequence((int) s, (int) b));
            long at = s;
            while (m.find()) at = s + m.start();
            int id = units.size();
            units.add(new Unit(id, file, (int) cu.getLineMap().getLineNumber(at), (int) cu.getLineMap().getLineNumber(s),
                (int) cu.getLineMap().getLineNumber(e), name, parent == null ? "" : parent, "method"));
            unitOfTree.put(node, id);
            Element el = trees.getElement(getCurrentPath());
            if (el != null) unitOf.put(el, id);
          }
          return super.visitMethod(node, parent);
        }
      }.scan(cu, null);
    }

    // Methods that override another, for dispatch.
    Map<Element, List<Integer>> overriders = new HashMap<>();
    for (var entry : unitOf.entrySet()) {
      ExecutableElement m = (ExecutableElement) entry.getKey();
      TypeElement type = (TypeElement) m.getEnclosingElement();
      Deque<javax.lang.model.type.TypeMirror> todo = new ArrayDeque<>(task.getTypes().directSupertypes(type.asType()));
      Set<Element> seen = new HashSet<>();
      while (!todo.isEmpty()) {
        var t = todo.pop();
        Element te = task.getTypes().asElement(t);
        if (!(te instanceof TypeElement) || !seen.add(te)) continue;
        for (Element member : te.getEnclosedElements()) {
          if (member instanceof ExecutableElement base && base.getSimpleName().equals(m.getSimpleName())
              && elements.overrides(m, base, type)) {
            overriders.computeIfAbsent(base, k -> new ArrayList<>()).add(entry.getValue());
          }
        }
        todo.addAll(task.getTypes().directSupertypes(t));
      }
    }

    Set<String> calls = new LinkedHashSet<>(), unknown = new LinkedHashSet<>();
    for (var cu : trees_) {
      String file = root.relativize(Paths.get(cu.getSourceFile().toUri())).toString();
      new TreePathScanner<Void, Integer>() {
        int line(Tree t) {
          return (int) cu.getLineMap().getLineNumber(pos.getEndPosition(cu, t) - 1);
        }
        @Override public Void visitMethod(MethodTree node, Integer caller) {
          return super.visitMethod(node, unitOfTree.getOrDefault(node, caller));
        }
        void use(Element el, String name, int line, int caller, String kind) {
          if (el instanceof ExecutableElement m) {
            if (m.getKind() != ElementKind.METHOD) return;
            Integer direct = unitOf.get(m);
            if (direct != null) calls.add(edge(direct, caller, file, line, kind, false));
            boolean external = trees.getTree(m) == null;
            for (int o : overriders.getOrDefault(m, List.of()))
              calls.add(edge(o, caller, file, line, kind, true).replace("}", ",\"x\":" + external + "}"));
          } else if (kind.equals("call")) {
            unknown.add("{\"name\":" + q(name) + ",\"c\":" + caller + ",\"f\":" + q(file) + ",\"l\":" + line + "}");
          }
        }
        @Override public Void visitMethodInvocation(MethodInvocationTree node, Integer caller) {
          ExpressionTree sel = node.getMethodSelect();
          String name = sel instanceof MemberSelectTree ms ? ms.getIdentifier().toString() : sel.toString();
          if (!name.equals("super") && !name.equals("this")) {
            Element el = trees.getElement(new TreePath(getCurrentPath(), sel));
            // The line of the name, which for `a\n.b()` is not the line of `a`.
            use(el, name, line(sel), caller == null ? -1 : caller, "call");
          }
          return super.visitMethodInvocation(node, caller);
        }
        @Override public Void visitMemberReference(MemberReferenceTree node, Integer caller) {
          use(trees.getElement(getCurrentPath()), node.getName().toString(), line(node), caller == null ? -1 : caller, "ref");
          return super.visitMemberReference(node, caller);
        }
      }.scan(cu, null);
    }
    System.out.println("{\"lang\":\"java\",\"files\":[" + analyzed.stream().map(JavaTruth::q).collect(Collectors.joining(","))
        + "],\"skipped\":[],\"units\":[" + units.stream().map(u -> "{\"id\":" + u.id + ",\"file\":" + q(u.file) + ",\"line\":" + u.line
            + ",\"start\":" + u.start + ",\"end\":" + u.end + ",\"name\":" + q(u.name) + ",\"parent\":" + q(u.parent) + ",\"kind\":\"method\"}")
            .collect(Collectors.joining(","))
        + "],\"calls\":[" + String.join(",", calls) + "],\"unknown\":[" + String.join(",", unknown) + "],\"stats\":{\"type_errors\":" + errors.size()
        + ",\"error_sample\":[" + errors.stream().limit(10).map(JavaTruth::q).collect(Collectors.joining(",")) + "]}}");
  }

  static String edge(int t, int c, String f, int l, String k, boolean d) {
    return "{\"t\":" + t + ",\"c\":" + c + ",\"f\":" + q(f) + ",\"l\":" + l + ",\"k\":\"" + k + "\",\"d\":" + d + "}";
  }

  static String q(String s) {
    StringBuilder b = new StringBuilder("\"");
    for (char c : s.toCharArray()) {
      if (c == '"' || c == '\\') b.append('\\').append(c);
      else if (c < 32) b.append(String.format("\\u%04x", (int) c));
      else b.append(c);
    }
    return b.append('"').toString();
  }
}
