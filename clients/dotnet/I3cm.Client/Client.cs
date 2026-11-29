using System.Net.Http.Headers;
using System.Net.Http.Json;
using System.Text.Json;
using System.Text.Json.Nodes;

namespace I3cm.Client;

/// <summary>An object as read, with the version a later write is checked against.</summary>
public sealed record Versioned(string Id, long Version, JsonObject Value)
{
    /// <summary>From the JSON of an object: <c>_id</c> (or <c>id</c>) and <c>_version</c>.</summary>
    public static Versioned FromJson(JsonObject o) =>
        new((string?)(o["_id"] ?? o["id"]) ?? throw new FormatException("object without _id"),
            (long?)o["_version"] ?? throw new FormatException("object without _version"), o);
}

/// <summary>One changed object of a conflict: expected and current version, current state if given.</summary>
public sealed record Changed(string Id, long Expected, long Current, JsonObject? Object);

/// <summary>
/// The result of a write against a version: written (<see cref="Saved"/>) or a conflict
/// (<see cref="Conflict"/>, nothing was written). Not an exception: look at it, or call
/// <see cref="ThrowOnConflict"/>. Ignoring it is warning I3CM001 (analyzer in the package).
/// </summary>
public sealed class SaveResult<T>
{
    private SaveResult(T? saved, IReadOnlyList<Changed>? conflict) { SavedValue = saved; Conflict = conflict; }
    public static SaveResult<T> Saved(T value) => new(value, null);
    public static SaveResult<T> Conflicted(IReadOnlyList<Changed> objects) => new(default, objects);
    public T? SavedValue { get; }
    /// <summary>The changed objects, or null when the write succeeded.</summary>
    public IReadOnlyList<Changed>? Conflict { get; }
    public bool IsConflict => Conflict is not null;
    /// <summary>The current state of an object of the conflict, to decide on and write again.</summary>
    public Versioned? Current(string id) => Conflict?.FirstOrDefault(c => c.Id == id) is { Object: { } o } c ? new Versioned(c.Id, c.Current, o) : null;
    /// <summary>The written value, or a <see cref="ConflictException"/>.</summary>
    public T ThrowOnConflict() => Conflict is null ? SavedValue! : throw new ConflictException(Conflict);
}

/// <summary>A conflict turned into an exception.</summary>
public sealed class ConflictException(IReadOnlyList<Changed> objects)
    : Exception($"version.changed: changed since read: {string.Join(", ", objects.Select(o => o.Id))}")
{
    public IReadOnlyList<Changed> Objects { get; } = objects;
}

/// <summary>An error answer of the API.</summary>
public sealed class ApiException(int status, string errorId, string? description, string? hint, JsonObject? @params)
    : Exception($"{errorId}: {description} ({status})")
{
    public int Status { get; } = status;
    public string ErrorId { get; } = errorId;
    public string? Description { get; } = description;
    public string? Hint { get; } = hint;
    public JsonObject Params { get; } = @params ?? new JsonObject();
}

/// <summary>A lock on objects; dispose or <see cref="ReleaseAsync"/> to free it.</summary>
public sealed class Lock(I3cmClient client, string id, IReadOnlyList<string> objects) : IAsyncDisposable
{
    public string Id { get; } = id;
    public IReadOnlyList<string> Objects { get; } = objects;
    /// <summary>Release the whole lock, or only some of its objects.</summary>
    public async Task ReleaseAsync(IEnumerable<string>? some = null, CancellationToken ct = default)
    {
        await client.ReleaseAsync(Id, some, ct);
        if (some is null) _released = true;
    }
    private bool _released;
    /// <summary>Releases the lock unless it was released already; a lock that expired meanwhile is no error.</summary>
    public async ValueTask DisposeAsync()
    {
        if (_released) return;
        try { await ReleaseAsync(); }
        catch (ApiException e) when (e.Status == 404) { _released = true; }
    }
}

/// <summary>The i3cm API over HttpClient (base address: the server, without /v1).</summary>
public sealed class I3cmClient(HttpClient http, string token)
{
    private HttpRequestMessage Req(HttpMethod m, string path, object? body = null)
    {
        // relative to the base address, so a path prefix there (https://host/i3cm/) is kept
        var r = new HttpRequestMessage(m, "v1" + path);
        r.Headers.Authorization = new AuthenticationHeaderValue("Bearer", token);
        if (body is not null) r.Content = JsonContent.Create(body);
        return r;
    }

    private async Task<JsonNode?> Send(HttpRequestMessage r, CancellationToken ct)
    {
        using var resp = await http.SendAsync(r, ct);
        var text = await resp.Content.ReadAsStringAsync(ct);
        JsonNode? node;
        try { node = string.IsNullOrWhiteSpace(text) ? null : JsonNode.Parse(text); }
        catch (System.Text.Json.JsonException)
        {
            // an answer that is not JSON (a proxy's error page): still an ApiException
            if (resp.IsSuccessStatusCode) throw;
            throw new ApiException((int)resp.StatusCode, "http.not_json", text.Length > 200 ? text[..200] : text, "the answer did not come from the API (a proxy in between?); check the base address and the proxy", null);
        }
        if (!resp.IsSuccessStatusCode)
            throw new ApiException((int)resp.StatusCode, (string?)node?["error_id"] ?? "unknown", (string?)node?["description"], (string?)node?["hint"], node?["params"] as JsonObject);
        return node;
    }

    /// <summary>Read an object with its version.</summary>
    public async Task<Versioned> GetAsync(string id, CancellationToken ct = default) =>
        Versioned.FromJson((JsonObject)(await Send(Req(HttpMethod.Get, $"/objects/{Uri.EscapeDataString(id)}"), ct))!);

    /// <summary>Write <paramref name="types"/> (as in an update operation) against the version read.
    /// Returns the new version, or the conflict with the current state; other errors throw.</summary>
    public async Task<SaveResult<long>> SaveAsync(Versioned obj, JsonObject types, Lock? lockHeld = null, CancellationToken ct = default)
    {
        var order = new JsonObject
        {
            ["ops"] = new JsonArray(new JsonObject { ["op"] = "update", ["id"] = obj.Id, ["types"] = types.DeepClone() }),
            ["expectVersions"] = new JsonObject { [obj.Id] = obj.Version },
        };
        if (lockHeld is not null) order["locks"] = new JsonArray(lockHeld.Id);
        var r = Req(HttpMethod.Post, "/orders", order);
        r.Headers.Add("Idempotency-Key", Guid.NewGuid().ToString());
        try
        {
            var res = await Send(r, ct);
            return SaveResult<long>.Saved((long)res!["txn"]!);
        }
        catch (ApiException e) when (e.ErrorId == "version.changed")
        {
            return SaveResult<long>.Conflicted(ParseConflict(e.Params));
        }
    }

    /// <summary>The changed objects of a version.changed error.</summary>
    public static IReadOnlyList<Changed> ParseConflict(JsonObject p)
    {
        static long Num(JsonNode? n) => n is JsonValue v && v.TryGetValue<long>(out var l) ? l : long.Parse((string)n!);
        if (p["objects"] is JsonArray list)
            return list.OfType<JsonObject>().Select(o => new Changed((string)o["id"]!, Num(o["expected"]), Num(o["current"]), o["object"]?.DeepClone() as JsonObject)).ToList();
        return [new Changed((string)p["id"]!, Num(p["expected"]), Num(p["current"]), null)];
    }

    /// <summary>Read, apply <paramref name="change"/> and save; on a conflict decide again on the
    /// current state, at most <paramref name="times"/> attempts.</summary>
    public async Task<long> RetryAsync(string id, Func<Versioned, JsonObject> change, int times = 3, CancellationToken ct = default)
    {
        var cur = await GetAsync(id, ct);
        for (var i = 0; ; i++)
        {
            var r = await SaveAsync(cur, change(cur), null, ct);
            if (!r.IsConflict) return r.SavedValue;
            if (i + 1 >= times) return r.ThrowOnConflict();
            cur = r.Current(id) ?? await GetAsync(id, ct);
        }
    }

    /// <summary>Lock objects for <paramref name="ttl"/> seconds (mode write or read).</summary>
    public async Task<Lock> LockAsync(IEnumerable<string> ids, string mode = "write", int ttl = 60, CancellationToken ct = default)
    {
        var list = ids.ToList();
        var r = await Send(Req(HttpMethod.Post, "/locks", new { objects = list, mode, ttl }), ct);
        return new Lock(this, (string)r!["lock"]!, list);
    }

    internal async Task ReleaseAsync(string id, IEnumerable<string>? some, CancellationToken ct)
    {
        if (some is null) await Send(Req(HttpMethod.Delete, $"/locks/{Uri.EscapeDataString(id)}"), ct);
        else await Send(Req(HttpMethod.Post, $"/locks/{Uri.EscapeDataString(id)}/release", new { ids = some.ToList() }), ct);
    }
}
