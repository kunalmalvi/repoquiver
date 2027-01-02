//! What well-known standard libraries declare, so that a use on one of their
//! values is not taken for a use of a project's definition of the same name.
//! Only what is listed is known; anything else stays unknown.

/// What a member of a Go standard library package or type gives. Types are
/// written `import/path.Name`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum GoMember {
    /// A type of the package.
    Type(&'static str),
    /// A value of the type: a package variable, or a field.
    Value(&'static str),
    /// A function or method whose first result is of the type.
    Func(&'static str),
}

/// What `name` of the package imported as `path` is.
pub(super) fn go_package(path: &str, name: &str) -> Option<GoMember> {
    use GoMember::{Func, Type, Value};
    let found = match (path, name) {
        ("net/http", "Request") => Type("net/http.Request"),
        ("net/http", "Response") => Type("net/http.Response"),
        ("net/http", "Header") => Type("net/http.Header"),
        ("net/http", "Client") => Type("net/http.Client"),
        ("net/http", "Server") => Type("net/http.Server"),
        ("net/http", "Cookie") => Type("net/http.Cookie"),
        ("net/http", "Transport") => Type("net/http.Transport"),
        ("net/http", "ServeMux") => Type("net/http.ServeMux"),
        ("net/http", "ResponseWriter") => Type("net/http.ResponseWriter"),
        ("net/http", "Handler") => Type("net/http.Handler"),
        ("net/http", "Flusher") => Type("net/http.Flusher"),
        ("net/http", "Hijacker") => Type("net/http.Hijacker"),
        ("net/http", "Pusher") => Type("net/http.Pusher"),
        ("net/http", "RoundTripper") => Type("net/http.RoundTripper"),
        ("net/http", "DefaultClient") => Value("net/http.Client"),
        ("net/http", "DefaultServeMux") => Value("net/http.ServeMux"),
        ("net/http", "DefaultTransport") => Value("net/http.RoundTripper"),
        ("net/http", "NewRequest" | "NewRequestWithContext") => Func("net/http.Request"),
        ("net/http", "Get" | "Post" | "PostForm" | "Head") => Func("net/http.Response"),
        ("net/http", "NewServeMux") => Func("net/http.ServeMux"),

        ("net/http/httptest", "ResponseRecorder") => Type("net/http/httptest.ResponseRecorder"),
        ("net/http/httptest", "Server") => Type("net/http/httptest.Server"),
        ("net/http/httptest", "NewRecorder") => Func("net/http/httptest.ResponseRecorder"),
        ("net/http/httptest", "NewRequest" | "NewRequestWithContext") => Func("net/http.Request"),
        ("net/http/httptest", "NewServer" | "NewTLSServer" | "NewUnstartedServer") => {
            Func("net/http/httptest.Server")
        }

        ("net/url", "URL") => Type("net/url.URL"),
        ("net/url", "Values") => Type("net/url.Values"),
        ("net/url", "Parse" | "ParseRequestURI") => Func("net/url.URL"),

        ("context", "Context") => Type("context.Context"),
        (
            "context",
            "Background" | "TODO" | "WithCancel" | "WithTimeout" | "WithDeadline" | "WithValue",
        ) => Func("context.Context"),

        ("sync", "WaitGroup") => Type("sync.WaitGroup"),
        ("sync", "Mutex") => Type("sync.Mutex"),
        ("sync", "RWMutex") => Type("sync.RWMutex"),
        ("sync", "Once") => Type("sync.Once"),
        ("sync", "Map") => Type("sync.Map"),
        ("sync", "Pool") => Type("sync.Pool"),
        ("sync", "Cond") => Type("sync.Cond"),
        ("sync", "NewCond") => Func("sync.Cond"),

        ("sync/atomic", "Bool") => Type("sync/atomic.Bool"),
        ("sync/atomic", "Int32") => Type("sync/atomic.Int32"),
        ("sync/atomic", "Int64") => Type("sync/atomic.Int64"),
        ("sync/atomic", "Uint32") => Type("sync/atomic.Uint32"),
        ("sync/atomic", "Uint64") => Type("sync/atomic.Uint64"),
        ("sync/atomic", "Uintptr") => Type("sync/atomic.Uintptr"),
        ("sync/atomic", "Value") => Type("sync/atomic.Value"),
        ("sync/atomic", "Pointer") => Type("sync/atomic.Pointer"),

        ("bytes", "Buffer") => Type("bytes.Buffer"),
        ("bytes", "Reader") => Type("bytes.Reader"),
        ("bytes", "NewBuffer" | "NewBufferString") => Func("bytes.Buffer"),
        ("bytes", "NewReader") => Func("bytes.Reader"),

        ("strings", "Builder") => Type("strings.Builder"),
        ("strings", "Reader") => Type("strings.Reader"),
        ("strings", "Replacer") => Type("strings.Replacer"),
        ("strings", "NewReader") => Func("strings.Reader"),
        ("strings", "NewReplacer") => Func("strings.Replacer"),

        ("os", "File") => Type("os.File"),
        ("os", "Process") => Type("os.Process"),
        ("os", "Stdin" | "Stdout" | "Stderr") => Value("os.File"),
        ("os", "Open" | "Create" | "OpenFile" | "CreateTemp" | "NewFile") => Func("os.File"),

        ("bufio", "Reader") => Type("bufio.Reader"),
        ("bufio", "Writer") => Type("bufio.Writer"),
        ("bufio", "Scanner") => Type("bufio.Scanner"),
        ("bufio", "ReadWriter") => Type("bufio.ReadWriter"),
        ("bufio", "NewReader" | "NewReaderSize") => Func("bufio.Reader"),
        ("bufio", "NewWriter" | "NewWriterSize") => Func("bufio.Writer"),
        ("bufio", "NewScanner") => Func("bufio.Scanner"),
        ("bufio", "NewReadWriter") => Func("bufio.ReadWriter"),

        ("time", "Time") => Type("time.Time"),
        ("time", "Timer") => Type("time.Timer"),
        ("time", "Ticker") => Type("time.Ticker"),
        ("time", "Duration") => Type("time.Duration"),
        ("time", "Location") => Type("time.Location"),
        ("time", "Now" | "Date" | "Unix") => Func("time.Time"),
        ("time", "NewTimer" | "AfterFunc") => Func("time.Timer"),
        ("time", "NewTicker") => Func("time.Ticker"),

        ("reflect", "Value") => Type("reflect.Value"),
        ("reflect", "Type") => Type("reflect.Type"),
        ("reflect", "StructField") => Type("reflect.StructField"),
        ("reflect", "ValueOf" | "Zero" | "New" | "Indirect") => Func("reflect.Value"),
        ("reflect", "TypeOf") => Func("reflect.Type"),

        ("mime/multipart", "FileHeader") => Type("mime/multipart.FileHeader"),
        ("mime/multipart", "Form") => Type("mime/multipart.Form"),
        ("mime/multipart", "Writer") => Type("mime/multipart.Writer"),
        ("mime/multipart", "Reader") => Type("mime/multipart.Reader"),
        ("mime/multipart", "NewWriter") => Func("mime/multipart.Writer"),

        ("encoding/xml", "Name") => Type("encoding/xml.Name"),
        ("encoding/xml", "StartElement") => Type("encoding/xml.StartElement"),
        ("encoding/xml", "Encoder") => Type("encoding/xml.Encoder"),
        ("encoding/xml", "Decoder") => Type("encoding/xml.Decoder"),
        ("encoding/xml", "NewEncoder") => Func("encoding/xml.Encoder"),
        ("encoding/xml", "NewDecoder") => Func("encoding/xml.Decoder"),

        ("encoding/json", "Encoder") => Type("encoding/json.Encoder"),
        ("encoding/json", "Decoder") => Type("encoding/json.Decoder"),
        ("encoding/json", "NewEncoder") => Func("encoding/json.Encoder"),
        ("encoding/json", "NewDecoder") => Func("encoding/json.Decoder"),

        ("log", "Logger") => Type("log.Logger"),
        ("log", "New" | "Default") => Func("log.Logger"),
        ("log/slog", "Logger") => Type("log/slog.Logger"),
        ("log/slog", "New" | "Default" | "With") => Func("log/slog.Logger"),

        ("regexp", "Regexp") => Type("regexp.Regexp"),
        ("regexp", "Compile" | "MustCompile") => Func("regexp.Regexp"),

        ("os/exec", "Cmd") => Type("os/exec.Cmd"),
        ("os/exec", "Command" | "CommandContext") => Func("os/exec.Cmd"),

        ("io", "Reader") => Type("io.Reader"),
        ("io", "Writer") => Type("io.Writer"),
        ("io", "Closer") => Type("io.Closer"),
        ("io", "ReadCloser") => Type("io.ReadCloser"),
        ("io", "WriteCloser") => Type("io.WriteCloser"),
        ("io", "ReadWriter") => Type("io.ReadWriter"),
        ("io", "ReadWriteCloser") => Type("io.ReadWriteCloser"),
        ("io", "StringWriter") => Type("io.StringWriter"),
        ("fmt", "Stringer") => Type("fmt.Stringer"),
        ("net", "Conn") => Type("net.Conn"),
        ("net", "Listener") => Type("net.Listener"),
        ("net", "Addr") => Type("net.Addr"),
        ("net", "IP") => Type("net.IP"),
        ("net", "IPNet") => Type("net.IPNet"),
        ("net", "Listen") => Func("net.Listener"),
        ("net", "Dial" | "DialTimeout") => Func("net.Conn"),
        ("net", "ParseIP") => Func("net.IP"),
        ("net/netip", "Addr") => Type("net/netip.Addr"),
        ("net/netip", "Prefix") => Type("net/netip.Prefix"),
        ("net/netip", "ParseAddr" | "MustParseAddr") => Func("net/netip.Addr"),
        ("net/netip", "ParsePrefix" | "MustParsePrefix") => Func("net/netip.Prefix"),

        ("testing", "T") => Type("testing.T"),
        ("testing", "B") => Type("testing.B"),
        ("testing", "M") => Type("testing.M"),
        ("testing", "F") => Type("testing.F"),
        _ => return None,
    };
    Some(found)
}

/// A field or method of a listed type whose own type is known too.
pub(super) fn go_member(kind: &str, name: &str) -> Option<GoMember> {
    use GoMember::{Func, Value};
    let found = match (kind, name) {
        ("net/http.Request", "Header" | "Trailer") => Value("net/http.Header"),
        ("net/http.Request", "URL") => Value("net/url.URL"),
        ("net/http.Request", "Body") => Value("io.ReadCloser"),
        ("net/http.Request", "Form" | "PostForm") => Value("net/url.Values"),
        ("net/http.Request", "MultipartForm") => Value("mime/multipart.Form"),
        ("net/http.Request", "Response") => Value("net/http.Response"),
        ("net/http.Request", "Context") => Func("context.Context"),
        ("net/http.Request", "WithContext" | "Clone") => Func("net/http.Request"),
        ("net/http.Response", "Header" | "Trailer") => Value("net/http.Header"),
        ("net/http.Response", "Body") => Value("io.ReadCloser"),
        ("net/http.Response", "Request") => Value("net/http.Request"),
        ("net/http.ResponseWriter", "Header") => Func("net/http.Header"),
        ("net/http.Header", "Clone") => Func("net/http.Header"),
        ("net/http.Client", "Do" | "Get" | "Post" | "PostForm" | "Head") => {
            Func("net/http.Response")
        }
        ("net/http/httptest.ResponseRecorder", "Body") => Value("bytes.Buffer"),
        ("net/http/httptest.ResponseRecorder", "HeaderMap") => Value("net/http.Header"),
        ("net/http/httptest.ResponseRecorder", "Header") => Func("net/http.Header"),
        ("net/http/httptest.ResponseRecorder", "Result") => Func("net/http.Response"),
        ("net/http/httptest.Server", "Config") => Value("net/http.Server"),
        ("net/http/httptest.Server", "Listener") => Value("net.Listener"),
        ("net/http/httptest.Server", "Client") => Func("net/http.Client"),
        ("net/url.URL", "Query") => Func("net/url.Values"),
        ("net.Listener", "Addr") => Func("net.Addr"),
        ("net.Conn", "LocalAddr" | "RemoteAddr") => Func("net.Addr"),
        ("reflect.Value", "Elem" | "Field" | "Index" | "Addr" | "Convert") => Func("reflect.Value"),
        ("reflect.Value", "Type") => Func("reflect.Type"),
        _ => return None,
    };
    Some(found)
}

/// The method set of a listed type that is an interface other types can
/// satisfy. Any other listed type is concrete: no project type is one.
pub(super) fn go_interface(kind: &str) -> Option<&'static [&'static str]> {
    let methods: &[&str] = match kind {
        "io.Reader" => &["Read"],
        "io.Writer" => &["Write"],
        "io.Closer" => &["Close"],
        "io.ReadCloser" => &["Read", "Close"],
        "io.WriteCloser" => &["Write", "Close"],
        "io.ReadWriter" => &["Read", "Write"],
        "io.ReadWriteCloser" => &["Read", "Write", "Close"],
        "io.StringWriter" => &["WriteString"],
        "fmt.Stringer" => &["String"],
        "context.Context" => &["Deadline", "Done", "Err", "Value"],
        "net/http.ResponseWriter" => &["Header", "Write", "WriteHeader"],
        "net/http.Handler" => &["ServeHTTP"],
        "net/http.Flusher" => &["Flush"],
        "net/http.Hijacker" => &["Hijack"],
        "net/http.Pusher" => &["Push"],
        "net/http.RoundTripper" => &["RoundTrip"],
        "net.Conn" => &[
            "Read",
            "Write",
            "Close",
            "LocalAddr",
            "RemoteAddr",
            "SetDeadline",
            "SetReadDeadline",
            "SetWriteDeadline",
        ],
        "net.Listener" => &["Accept", "Close", "Addr"],
        "net.Addr" => &["Network", "String"],
        _ => return None,
    };
    Some(methods)
}

/// Modules of Python's standard library, which an absolute import from inside a
/// package means rather than a module of the same name in it.
pub(super) fn python_module(name: &str) -> bool {
    matches!(
        name,
        "abc"
            | "argparse"
            | "array"
            | "ast"
            | "asyncio"
            | "base64"
            | "bisect"
            | "calendar"
            | "codecs"
            | "collections"
            | "configparser"
            | "contextlib"
            | "copy"
            | "csv"
            | "ctypes"
            | "dataclasses"
            | "datetime"
            | "decimal"
            | "difflib"
            | "email"
            | "enum"
            | "errno"
            | "functools"
            | "gettext"
            | "glob"
            | "gzip"
            | "hashlib"
            | "heapq"
            | "hmac"
            | "html"
            | "http"
            | "importlib"
            | "inspect"
            | "io"
            | "itertools"
            | "json"
            | "locale"
            | "logging"
            | "math"
            | "mimetypes"
            | "multiprocessing"
            | "numbers"
            | "operator"
            | "os"
            | "pathlib"
            | "pickle"
            | "platform"
            | "pprint"
            | "queue"
            | "random"
            | "re"
            | "secrets"
            | "shlex"
            | "shutil"
            | "signal"
            | "site"
            | "socket"
            | "socketserver"
            | "sqlite3"
            | "ssl"
            | "stat"
            | "string"
            | "struct"
            | "subprocess"
            | "sys"
            | "tarfile"
            | "tempfile"
            | "textwrap"
            | "threading"
            | "time"
            | "timeit"
            | "tokenize"
            | "traceback"
            | "types"
            | "typing"
            | "unicodedata"
            | "unittest"
            | "urllib"
            | "uuid"
            | "warnings"
            | "weakref"
            | "xml"
            | "zipfile"
            | "zlib"
    )
}

/// A class of Python's standard library, whose values are of it.
pub(super) fn python_class(module: &str, name: &str) -> bool {
    matches!(
        (module, name),
        ("socket", "socket")
            | (
                "threading",
                "Thread" | "Lock" | "RLock" | "Event" | "Condition" | "Semaphore" | "local"
            )
            | ("queue", "Queue" | "LifoQueue" | "PriorityQueue")
            | ("io", "BytesIO" | "StringIO")
            | (
                "collections",
                "OrderedDict" | "defaultdict" | "deque" | "Counter"
            )
            | ("zipfile", "ZipFile")
            | ("tarfile", "TarFile")
            | ("argparse", "ArgumentParser")
            | ("configparser", "ConfigParser")
            | ("uuid", "UUID")
            | ("datetime", "datetime" | "date" | "timedelta" | "timezone")
            | ("pathlib", "Path" | "PurePath")
            | ("logging", "Logger")
            | ("subprocess", "Popen")
            | ("tempfile", "TemporaryDirectory")
    )
}

/// The types of the JDK whose supertypes are listed, so that a value declared
/// as one is told from project types that are not of it.
pub(super) fn jdk_supertypes(name: &str) -> Option<&'static [&'static str]> {
    let supers: &[&str] = match name {
        "Object" | "Iterable" | "Iterator" | "AutoCloseable" | "Comparable" | "Serializable"
        | "Cloneable" | "RandomAccess" | "CharSequence" | "Appendable" | "Flushable"
        | "Runnable" | "Callable" | "Comparator" => &[],
        "Closeable" => &["AutoCloseable"],
        // `java.lang.reflect`.
        "Type" => &[],
        "GenericArrayType" | "ParameterizedType" | "WildcardType" | "TypeVariable" => &["Type"],
        "Collection" => &["Iterable"],
        "List" | "Set" | "Queue" => &["Collection"],
        "Deque" => &["Queue"],
        "SortedSet" => &["Set"],
        "NavigableSet" => &["SortedSet"],
        "Map" => &[],
        "SortedMap" | "ConcurrentMap" => &["Map"],
        "NavigableMap" => &["SortedMap"],
        "AbstractCollection" => &["Collection"],
        "AbstractList" => &["AbstractCollection", "List"],
        "AbstractSet" => &["AbstractCollection", "Set"],
        "AbstractMap" => &["Map"],
        "ArrayList" => &["AbstractList", "RandomAccess", "Cloneable", "Serializable"],
        "LinkedList" => &["AbstractList", "Deque", "Cloneable", "Serializable"],
        "ArrayDeque" => &["AbstractCollection", "Deque", "Cloneable", "Serializable"],
        "PriorityQueue" => &["AbstractCollection", "Queue", "Serializable"],
        "HashSet" => &["AbstractSet", "Cloneable", "Serializable"],
        "LinkedHashSet" => &["HashSet"],
        "TreeSet" => &["AbstractSet", "NavigableSet", "Cloneable", "Serializable"],
        "HashMap" => &["AbstractMap", "Cloneable", "Serializable"],
        "LinkedHashMap" => &["HashMap"],
        "TreeMap" => &["AbstractMap", "NavigableMap", "Cloneable", "Serializable"],
        "ConcurrentHashMap" => &["AbstractMap", "ConcurrentMap", "Serializable"],
        "Writer" => &["Appendable", "Closeable", "Flushable"],
        "StringWriter" | "CharArrayWriter" => &["Writer"],
        "OutputStreamWriter" => &["Writer"],
        "FileWriter" => &["OutputStreamWriter"],
        "BufferedWriter" | "PrintWriter" => &["Writer"],
        "Reader" => &["Closeable"],
        "StringReader" | "CharArrayReader" | "InputStreamReader" | "BufferedReader" => &["Reader"],
        "FileReader" => &["InputStreamReader"],
        "InputStream" => &["Closeable"],
        "ByteArrayInputStream" | "FileInputStream" => &["InputStream"],
        "OutputStream" => &["Closeable", "Flushable"],
        "ByteArrayOutputStream" | "FileOutputStream" => &["OutputStream"],
        "PrintStream" => &["OutputStream", "Appendable"],
        "StringBuilder" | "StringBuffer" => &["CharSequence", "Appendable", "Serializable"],
        "String" => &["CharSequence", "Comparable", "Serializable"],
        "Number" => &["Serializable"],
        "Integer" | "Long" | "Double" | "Float" | "Short" | "Byte" => &["Number", "Comparable"],
        "BigInteger" | "BigDecimal" => &["Number", "Comparable"],
        "Boolean" | "Character" => &["Serializable", "Comparable"],
        "AtomicInteger" | "AtomicLong" => &["Number"],
        "Date" => &["Serializable", "Cloneable", "Comparable"],
        "UUID" => &["Serializable", "Comparable"],
        "URI" => &["Serializable", "Comparable"],
        "URL" => &["Serializable"],
        "Optional" | "Pattern" | "Matcher" | "Thread" | "Class" | "Arrays" | "Objects"
        | "Collections" | "Files" | "Paths" | "Collectors" | "Charset" | "StandardCharsets"
        | "Enum" | "Record" | "AtomicReference" | "AtomicBoolean" | "CountDownLatch" => &[],
        "BaseStream" => &["AutoCloseable"],
        "Stream" | "IntStream" | "LongStream" | "DoubleStream" => &["BaseStream"],
        "Path" => &["Comparable", "Iterable"],
        "Duration" | "Instant" | "LocalDate" | "LocalTime" | "LocalDateTime" | "ZonedDateTime"
        | "OffsetDateTime" => &["Comparable", "Serializable"],
        "Future" => &[],
        "CompletableFuture" => &["Future"],
        "Executor" => &[],
        "ExecutorService" => &["Executor", "AutoCloseable"],
        "Lock" => &[],
        "ReentrantLock" => &["Lock", "Serializable"],
        "AnnotatedElement" | "GenericDeclaration" | "Member" | "Annotation" => &[],
        "AccessibleObject" => &["AnnotatedElement"],
        "Field" => &["AccessibleObject", "Member"],
        "Executable" => &["AccessibleObject", "Member", "GenericDeclaration"],
        "Method" | "Constructor" => &["Executable"],
        "Throwable" => &["Serializable"],
        "Exception" | "Error" => &["Throwable"],
        "IOException" | "ReflectiveOperationException" => &["Exception"],
        "RuntimeException" => &["Exception"],
        "IllegalArgumentException"
        | "IllegalStateException"
        | "NullPointerException"
        | "UnsupportedOperationException"
        | "IndexOutOfBoundsException"
        | "NoSuchElementException"
        | "ClassCastException"
        | "NumberFormatException" => &["RuntimeException"],
        _ => return None,
    };
    Some(supers)
}
