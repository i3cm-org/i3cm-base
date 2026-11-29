using System.Collections.Immutable;
using Microsoft.CodeAnalysis;
using Microsoft.CodeAnalysis.Diagnostics;
using Microsoft.CodeAnalysis.Operations;

namespace I3cm.Client.Analyzers;

/// <summary>I3CM001: the SaveResult of a write is ignored, so a conflict would go unnoticed.</summary>
[DiagnosticAnalyzer(LanguageNames.CSharp)]
public sealed class IgnoredSaveResultAnalyzer : DiagnosticAnalyzer
{
    public static readonly DiagnosticDescriptor Rule = new(
        "I3CM001", "SaveResult ignored",
        "The result of '{0}' is ignored: a conflict (version.changed) would go unnoticed; look at it, call ThrowOnConflict() or use RetryAsync",
        "Usage", DiagnosticSeverity.Warning, isEnabledByDefault: true);

    public override ImmutableArray<DiagnosticDescriptor> SupportedDiagnostics => ImmutableArray.Create(Rule);

    public override void Initialize(AnalysisContext context)
    {
        context.ConfigureGeneratedCodeAnalysis(GeneratedCodeAnalysisFlags.None);
        context.EnableConcurrentExecution();
        context.RegisterOperationAction(Check, OperationKind.ExpressionStatement);
    }

    private static void Check(OperationAnalysisContext ctx)
    {
        var op = ((IExpressionStatementOperation)ctx.Operation).Operation;
        if (op is IAwaitOperation aw) op = aw.Operation;
        if (op is not IInvocationOperation inv) return;
        var t = inv.Type as INamedTypeSymbol;
        // Task<SaveResult<T>> awaited or not, ValueTask<SaveResult<T>>, SaveResult<T>
        if (t is { Name: "Task" or "ValueTask", TypeArguments.Length: 1 }) t = t.TypeArguments[0] as INamedTypeSymbol;
        if (t is { Name: "SaveResult", ContainingNamespace: { Name: "Client", ContainingNamespace.Name: "I3cm" } })
            ctx.ReportDiagnostic(Diagnostic.Create(Rule, inv.Syntax.GetLocation(), inv.TargetMethod.Name));
    }
}
