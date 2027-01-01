using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Controls;

namespace RustyPreview;

public sealed partial class MainWindow
{
    private readonly DispatcherTimer exportTimer = new() { Interval = TimeSpan.FromMilliseconds(200) };
    private readonly List<(Grid Command, Grid Progress, ProgressBar Value, ComboBox Scope, TextBox Name, ComboBox Extension, bool Saved)> exportBars = [];
    private bool exporting;

    private Grid ExportBar(bool saved)
    {
        var scope = new ComboBox { ItemsSource = saved ? new[] { "Bookmarks" } : new[] { "All matches", "Selected line", "Bookmarks" }, SelectedIndex = 0 };
        AutomationProperties.SetName(scope, "Lines to export");
        var name = new TextBox { Text = saved ? "Bookmarks" : "Log extract", MaxLength = 120,
            PlaceholderText = "File name", IsSpellCheckEnabled = false };
        AutomationProperties.SetName(name, "New log name without extension");
        var extension = new ComboBox { ItemsSource = new[] { ".log", ".txt" }, SelectedIndex = saved ? 1 : 0 };
        AutomationProperties.SetName(extension, "Export file extension");
        var start = ActionButton("Export new in…", async () =>
        {
            string kind = saved || scope.SelectedIndex == 2 ? "bookmarks" : scope.SelectedIndex == 0 ? "matches" : "selected";
            await StartExportAsync(kind, name.Text.Trim(), (string)extension.SelectedItem);
        });
        var fields = Row(saved ? RustyUi.Cell("File name", muted: true) : scope, name, extension);
        var command = RustyUi.Pair(fields, start, 510, 2.6);
        start.HorizontalAlignment = HorizontalAlignment.Stretch;
        var value = new ProgressBar { Maximum = 1, VerticalAlignment = VerticalAlignment.Center };
        AutomationProperties.SetName(value, "Log export progress");
        var cancel = ActionButton("Cancel export", async () => { await CallAsync(new { op = "cancel" }); });
        var progress = Row(RustyUi.Cell("Exporting…", muted: true), value, cancel);
        progress.Visibility = Visibility.Collapsed;
        exportBars.Add((command, progress, value, scope, name, extension, saved));
        return new Grid { Children = { command, progress } };
    }

    private void UpdateExportLayout()
    {
        foreach (var bar in exportBars)
        {
            bar.Command.Visibility = ShowIf(!exporting && (!bar.Saved || bookmarkCount != 0));
            bar.Progress.Visibility = ShowIf(exporting);
        }
    }

    private void SetExporting(bool running)
    {
        exporting = running;
        UpdateExportLayout();
        foreach (var bar in exportBars) bar.Value.Value = 0;
        if (running) exportTimer.Start(); else exportTimer.Stop();
    }

    private async Task ExportPageAsync()
    {
        if (logPage >= exportBars.Count || exporting || pickingExport || opening) return;
        var bar = exportBars[logPage];
        if (watchingPage && frame == null) return;
        if (watchingPage && bar.Scope.SelectedIndex != 0 &&
            !await ConfirmAsync("Export all matching lines?", "Ctrl+S exports all matches. To keep the current scope, cancel and choose Export new in… instead.", "Choose folder")) return;
        await StartExportAsync(watchingPage ? "matches" : "bookmarks", bar.Name.Text.Trim(), (string)bar.Extension.SelectedItem);
    }

    private async Task StartExportAsync(string kind, string name, string extension)
    {
        if (exporting || pickingExport || opening || marking) return;
        if (name.Length == 0 || name.IndexOfAny(Path.GetInvalidFileNameChars()) >= 0)
            throw new ArgumentException("Enter a valid file name.");
        if (kind == "bookmarks" && bookmarkCount == 0) throw new InvalidOperationException("Bookmark some lines first.");
        if (kind != "bookmarks" && filterPending) throw new InvalidOperationException("Apply or reset the changed filters before exporting.");
        if (kind != "bookmarks" && (retrying || frame?.Detail == null)) throw new InvalidOperationException("Select a line from the current log first.");
        if (kind == "matches" && frame?.Scanning == true) throw new InvalidOperationException("Wait for indexing to finish before exporting all matches.");
        pickingExport = true;
        watch.Stop();
        try
        {
            if (await OpenFolderAsync() is not string folder) return;
            string path = Path.Combine(folder, name + extension);
            await CallAsync(new { op = "export", kind, path, generation = frame?.Generation, number = frame?.Detail?.Number, position = frame?.Position });
            SetExporting(true);
        }
        finally { pickingExport = false; ArmWatch(); }
    }

    private async Task ExportProgressAsync()
    {
        exportTimer.Stop();
        bool pending = false;
        try
        {
            var progress = await CallAsync(new { op = "progress" });
            if (progress.GetProperty("done").GetBoolean())
            {
                if (progress.TryGetProperty("cancelled", out _)) Notify("Export cancelled.");
                else Notify($"Exported {progress.GetProperty("count").GetInt64():N0} lines to {progress.GetProperty("path").GetString()}", InfoBarSeverity.Success);
                return;
            }
            foreach (var bar in exportBars) bar.Value.Value = progress.GetProperty("fraction").GetDouble();
            pending = true;
        }
        finally
        {
            if (pending) exportTimer.Start(); else SetExporting(false);
        }
    }
}
