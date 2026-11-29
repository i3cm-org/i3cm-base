# I3cm.Client (.NET)

Client for the i3cm API with optimistic concurrency as results:

```csharp
var c = new I3cmClient(new HttpClient { BaseAddress = new Uri("https://i3cm.example") }, token);
var doc = await c.GetAsync(id);                                  // Versioned: Id, Version, Value
var r = await c.SaveAsync(doc, new JsonObject { ["x:Doc"] = new JsonObject { ["title"] = "New" } });
if (r.IsConflict) { var current = r.Current(id); /* decide on it, save again */ }
r.ThrowOnConflict();                                             // or: the new version, else ConflictException
await c.RetryAsync(id, cur => /* changes from cur */ new JsonObject());
await using var l = await c.LockAsync([a, b]);                   // released on dispose; l.ReleaseAsync([a]) for some
```

`SaveResult<T>` is not an exception. Ignoring it is warning **I3CM001** (analyzer shipped in the
package). Other error answers throw `ApiException` with `ErrorId`, `Hint`, `Params`.

Build and test in a container (no local .NET needed):

```sh
docker run --rm -v "$PWD":/src -w /src mcr.microsoft.com/dotnet/sdk:8.0 \
  sh -c 'dotnet test I3cm.Client.Tests && dotnet pack I3cm.Client -c Release -o out'
```
