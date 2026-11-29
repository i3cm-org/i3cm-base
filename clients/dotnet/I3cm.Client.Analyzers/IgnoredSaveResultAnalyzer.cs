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
        INamedTypeSymbol? t;
        if (op is IAwaitOperation aw)
        {
            // the awaited value: SaveResult<T> whatever was awaited (Task, ValueTask, ConfigureAwait(false), …)
            t = aw.Type as INamedTypeSymbol;
            op = aw.Operation;
        }
        else t = null;
        op = Unwrap(op);
        if (op is not IInvocationOperation inv) return;
        if (t is null)
        {
            t = inv.Type as INamedTypeSymbol;
            // a task not awaited: Task<SaveResult<T>> or ValueTask<SaveResult<T>>
            if (t is { Name: "Task" or "ValueTask", TypeArguments.Length: 1 }) t = t.TypeArguments[0] as INamedTypeSymbol;
        }
        if (t is { Name: "SaveResult", ContainingNamespace: { Name: "Client", ContainingNamespace.Name: "I3cm" } })
            ctx.ReportDiagnostic(Diagnostic.Create(Rule, inv.Syntax.GetLocation(), Target(inv).TargetMethod.Name));
    }

    /// <summary>The call behind `.ConfigureAwait(…)`, `?.` and conversions.</summary>
    private static IOperation Unwrap(IOperation op)
    {
        while (true)
        {
            switch (op)
            {
                case IConversionOperation c: op = c.Operand; break;
                case IConditionalAccessOperation ca: op = ca.WhenNotNull; break;
                default: return op;
            }
        }
    }

    /// <summary>For `x.SaveAsync(…).ConfigureAwait(false)` the save call, else the call itself.</summary>
    private static IInvocationOperation Target(IInvocationOperation inv) =>
        inv.TargetMethod.Name == "ConfigureAwait" && inv.Instance is IInvocationOperation inner ? inner : inv;
}
