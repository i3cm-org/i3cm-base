using System.Collections.Immutable;
using System.Net;
using System.Text;
using System.Text.Json.Nodes;
using I3cm.Client;
using I3cm.Client.Analyzers;
using Microsoft.CodeAnalysis;
using Microsoft.CodeAnalysis.CSharp;
using Microsoft.CodeAnalysis.Diagnostics;
using Xunit;

public sealed class FakeHandler(Func<HttpRequestMessage, string?, (HttpStatusCode, string)> answer) : HttpMessageHandler
{
    public List<(HttpMethod, string, string?)> Calls { get; } = [];
    protected override async Task<HttpResponseMessage> SendAsync(HttpRequestMessage r, CancellationToken ct)
    {
        var body = r.Content is null ? null : await r.Content.ReadAsStringAsync(ct);
        Calls.Add((r.Method, r.RequestUri!.AbsolutePath, body));
        var (status, text) = answer(r, body);
        return new HttpResponseMessage(status) { Content = new StringContent(text, Encoding.UTF8, "application/json") };
    }
}

public class ClientTests
{
    const string Conflict = """{"error_id":"version.changed","description":"changed","hint":"decide","params":{"id":"a","expected":"3","current":"5","objects":[{"id":"a","expected":3,"current":5,"object":{"_id":"a","_version":5,"n":7}}]}}""";

    static I3cmClient Client(FakeHandler h) => new(new HttpClient(h) { BaseAddress = new Uri("http://i3cm.test") }, "tok");

    [Fact]
    public async Task A_conflict_is_a_result_with_the_current_state_not_an_exception()
    {
        var h = new FakeHandler((r, _) => r.Method == HttpMethod.Get ? (HttpStatusCode.OK, """{"_id":"a","_version":3,"n":1}""") : (HttpStatusCode.Conflict, Conflict));
        var c = Client(h);
        var read = await c.GetAsync("a");
        var r = await c.SaveAsync(read, new JsonObject { ["x:T"] = new JsonObject { ["n"] = 2 } });
        Assert.True(r.IsConflict);
        Assert.Equal(5, r.Current("a")!.Version);
        Assert.Equal(7, (int)r.Current("a")!.Value["n"]!);
        Assert.Contains("\"expectVersions\":{\"a\":3}", h.Calls[1].Item3);
        Assert.Throws<ConflictException>(() => r.ThrowOnConflict());
    }

    [Fact]
    public async Task Other_errors_throw_ApiException_with_error_id_and_hint()
    {
        var c = Client(new FakeHandler((_, _) => (HttpStatusCode.NotFound, """{"error_id":"rights.denied","description":"no","hint":"ask for write"}""")));
        var e = await Assert.ThrowsAsync<ApiException>(() => c.SaveAsync(new Versioned("a", 1, new JsonObject()), new JsonObject()));
        Assert.Equal(("rights.denied", "ask for write", 404), (e.ErrorId, e.Hint, e.Status));
    }

    [Fact]
    public async Task Retry_decides_again_on_the_current_state()
    {
        var n = 0;
        var c = Client(new FakeHandler((r, body) => r.Method == HttpMethod.Get ? (HttpStatusCode.OK, """{"_id":"a","_version":3,"n":1}""")
            : ++n == 1 ? (HttpStatusCode.Conflict, Conflict) : (HttpStatusCode.OK, $$"""{"txn":9,"seen":{{(body!.Contains("\"a\":5") ? "true" : "false")}}}""")));
        Assert.Equal(9, await c.RetryAsync("a", cur => new JsonObject { ["x:T"] = new JsonObject { ["n"] = (int)cur.Value["n"]! + 1 } }));
    }

    [Fact]
    public async Task Locks_release_some_objects_or_all()
    {
        var h = new FakeHandler((r, _) => (HttpStatusCode.OK, r.RequestUri!.AbsolutePath == "/v1/locks" ? """{"lock":"lk_1","objects":["a","b"]}""" : "{}"));
        await using (var l = await Client(h).LockAsync(["a", "b"]))
            await l.ReleaseAsync(["a"]);
        Assert.Equal(["/v1/locks", "/v1/locks/lk_1/release", "/v1/locks/lk_1"], h.Calls.Select(c => c.Item2));
        Assert.Equal(HttpMethod.Delete, h.Calls[2].Item1);
    }
    [Fact]
    public async Task A_lock_released_by_hand_or_expired_is_no_error_at_dispose()
    {
        var h = new FakeHandler((r, _) => r.RequestUri!.AbsolutePath == "/v1/locks" ? (HttpStatusCode.OK, """{"lock":"lk_1","objects":["a"]}""") : (HttpStatusCode.OK, "{}"));
        await using (var l = await Client(h).LockAsync(["a"]))
            await l.ReleaseAsync();
        Assert.Equal(2, h.Calls.Count);
        var gone = new FakeHandler((r, _) => r.RequestUri!.AbsolutePath == "/v1/locks" ? (HttpStatusCode.OK, """{"lock":"lk_2","objects":["a"]}""") : (HttpStatusCode.NotFound, """{"error_id":"lock.unknown"}"""));
        await using (await Client(gone).LockAsync(["a"])) { }
    }

    [Fact]
    public async Task A_path_prefix_in_the_base_address_is_kept_and_a_proxy_page_is_an_ApiException()
    {
        var h = new FakeHandler((_, _) => (HttpStatusCode.BadGateway, "<html>bad gateway</html>"));
        var c = new I3cmClient(new HttpClient(h) { BaseAddress = new Uri("http://host.test/i3cm/") }, "tok");
        var e = await Assert.ThrowsAsync<ApiException>(() => c.GetAsync("a"));
        Assert.Equal((502, "http.not_json"), (e.Status, e.ErrorId));
        Assert.Equal("/i3cm/v1/objects/a", h.Calls[0].Item2);
    }
}

public class AnalyzerTests
{
    static async Task<ImmutableArray<Diagnostic>> Analyze(string code)
    {
        var refs = AppDomain.CurrentDomain.GetAssemblies().Where(a => !a.IsDynamic && a.Location != "").Select(a => MetadataReference.CreateFromFile(a.Location)).ToList();
        refs.Add(MetadataReference.CreateFromFile(typeof(SaveResult<>).Assembly.Location));
        var comp = CSharpCompilation.Create("probe", [CSharpSyntaxTree.ParseText(code)], refs, new CSharpCompilationOptions(OutputKind.DynamicallyLinkedLibrary));
        return await comp.WithAnalyzers([new IgnoredSaveResultAnalyzer()]).GetAnalyzerDiagnosticsAsync();
    }

    const string Head = "using I3cm.Client; using System.Text.Json.Nodes; using System.Threading.Tasks; class P { async Task M(I3cmClient c, Versioned v) {";

    [Fact]
    public async Task An_ignored_SaveResult_is_I3CM001()
    {
        var d = await Analyze(Head + " await c.SaveAsync(v, new JsonObject()); } }");
        Assert.Equal("I3CM001", Assert.Single(d).Id);
    }

    [Fact]
    public async Task ConfigureAwait_does_not_hide_an_ignored_SaveResult()
    {
        var d = await Analyze(Head + " await c.SaveAsync(v, new JsonObject()).ConfigureAwait(false); } }");
        Assert.Equal("I3CM001", Assert.Single(d).Id);
    }

    [Fact]
    public async Task A_used_SaveResult_is_fine()
    {
        Assert.Empty(await Analyze(Head + " var r = await c.SaveAsync(v, new JsonObject()); r.ThrowOnConflict(); (await c.SaveAsync(v, new JsonObject())).ThrowOnConflict(); } }"));
    }
}
