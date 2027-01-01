using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Input;
using Windows.ApplicationModel.DataTransfer;
using Windows.System;

namespace RustyPreview;

public sealed partial class MainWindow
{
    private readonly List<Action> detailPanels = [];
    private bool showDetails = true;
    private Inspection? savedInspection;
    private (long Generation, long Number)? lastBookmark;

    private bool CanOpenLog => !opening && !marking && !exporting && !pickingExport && !hostDialog;

    private async Task PickLogAsync()
    {
        if (CanOpenLog && await OpenFileAsync() is string path) await OpenLogAsync([path], paused: false);
    }

    private async Task<bool> CanClearLogFiltersAsync() =>
        frame == null || (filter.Text.Length == 0 && lineNumber.Text.Length == 0 && matchCase.IsChecked != true &&
            regex.IsChecked != true && severity.SelectedIndex <= 0) ||
        await ConfirmAsync("Clear the current filters?", "This clears the search and line number. Bookmarks and source files are unchanged.", "Continue");

    private async Task OpenLogAsync(string[] paths, bool paused)
    {
        if (!CanOpenLog) throw new InvalidOperationException("Finish the current file operation first.");
        if (paths.Length != 1) throw new ArgumentException("Choose one UTF-8 log at a time.");
        opening = true;
        watch.Stop();
        filterDelay.Stop();
        liveControls.IsEnabled = false;
        try
        {
            if (!await CanClearLogFiltersAsync()) return;
            await ReadFrameAsync(new { op = "open", paths, paused }, reset: true);
            if (!watchingPage) GoTo(0);
            if (paused) Notify("Opened for review. Choose Resume to follow new writes.");
        }
        finally
        {
            opening = false;
            liveControls.IsEnabled = true;
            if (filterPending) filterDelay.Start();
            ArmWatch();
        }
    }

    private void InstallLogDrop()
    {
        Root.AllowDrop = true;
        Root.DragOver += (_, args) =>
        {
            if (!args.DataView.Contains(StandardDataFormats.StorageItems)) return;
            args.AcceptedOperation = CanOpenLog ? DataPackageOperation.Copy : DataPackageOperation.None;
            args.Handled = true;
        };
        Root.Drop += async (_, args) =>
        {
            if (!args.DataView.Contains(StandardDataFormats.StorageItems)) return;
            args.Handled = true;
            if (!CanOpenLog) return;
            var deferral = args.GetDeferral();
            string[]? paths = null;
            try
            {
                await GuardAsync(async () =>
                {
                    var items = await args.DataView.GetStorageItemsAsync();
                    if (items.Count != 1) throw new ArgumentException("Drop one local log at a time.");
                    paths = items.Select(item => item.Path).ToArray();
                });
            }
            finally { deferral.Complete(); }
            if (paths != null) await GuardAsync(() => OpenLogAsync(paths, paused: false));
        };
    }

    private Button DetailsButton()
    {
        var button = IconButton("\uE8A1", "Toggle line details (F4)");
        button.Click += (_, _) => DisplayDetails(!showDetails);
        return button;
    }

    private void DisplayDetails(bool visible)
    {
        showDetails = visible;
        RefreshDetailLayout();
    }

    private void RefreshDetailLayout()
    {
        foreach (var fit in detailPanels) fit();
    }

    private static void ShowDetailPage(string text, TextBox viewer, Grid controls)
    {
        const int pageSize = 12 * 1024;
        var offsets = new List<int> { 0 };
        while (offsets[^1] + pageSize < text.Length)
        {
            int end = offsets[^1] + pageSize;
            if (char.IsHighSurrogate(text[end - 1])) end--;
            offsets.Add(end);
        }
        int index = 0;
        var previousPart = IconButton("\uE76B", "Previous part of this line");
        var nextPart = IconButton("\uE76C", "Next part of this line");
        var position = Caption("");
        position.VerticalAlignment = VerticalAlignment.Center;
        position.HorizontalAlignment = HorizontalAlignment.Center;
        void Render()
        {
            int end = index + 1 == offsets.Count ? text.Length : offsets[index + 1];
            viewer.Text = text[offsets[index]..end].Replace('\0', '␀');
            viewer.Select(0, 0);
            position.Text = $"Part {index + 1:N0} of {offsets.Count:N0}";
            previousPart.IsEnabled = index > 0;
            nextPart.IsEnabled = end < text.Length;
        }
        previousPart.Click += (_, _) => { index--; Render(); };
        nextPart.Click += (_, _) => { index++; Render(); };
        controls.Children.Clear();
        controls.Visibility = ShowIf(offsets.Count > 1);
        controls.Children.Add(Row(previousPart, position, nextPart));
        Render();
    }

    private Task CopyLineAsync(Inspection line, string text)
    {
        if (text.Contains('\0')) throw new ArgumentException("This line contains NUL bytes. Export it instead.");
        var data = new DataPackage();
        data.SetText(text);
        if (!Clipboard.SetContentWithOptions(data, new ClipboardContentOptions { IsAllowedInHistory = false, IsRoamable = false }))
            throw new InvalidOperationException("Clipboard unavailable. Try copying again.");
        if (line.Clipped || line.Lossy) Notify("Copied the display text. Export the line to keep all original bytes.", InfoBarSeverity.Warning);
        else Notify("Copied the full displayed line.", InfoBarSeverity.Success);
        return Task.CompletedTask;
    }

    private async Task ToggleBookmarkAsync()
    {
        if (opening || marking) return;
        marking = true;
        try
        {
            int index = savedRows.SelectedIndex;
            if (watchingPage && frame is { Detail: { } line } current)
            {
                await ReadFrameAsync(new { op = "bookmark", generation = current.Generation, number = line.Number });
                if (bookmarkCount > current.Bookmarks) lastBookmark = (current.Generation, line.Number);
            }
            else if (logPage == 1 && index >= 0 && index < marks.Length)
            {
                var saved = marks[index];
                if (!await ConfirmAsync("Remove this snapshot?", "The saved text may no longer exist in the log.", "Remove")) return;
                await CallAsync(new { op = "remove", generation = saved.Generation, number = saved.Row.Number });
                await LoadSavedAsync();
            }
        }
        finally { marking = false; }
    }

    private Task FirstMatchAsync() => frame is { } current
        ? ReadFrameAsync(new { op = "select", generation = current.Generation, ordinal = 0 })
        : Task.CompletedTask;

    private Task MoveMatchAsync(int delta)
    {
        if (watchingPage && frame != null) return ReadFrameAsync(new { op = "move", delta });
        if (logPage == 1 && marks.Length > 0)
        {
            savedRows.SelectedIndex = Math.Clamp(savedRows.SelectedIndex + delta, 0, marks.Length - 1);
            savedRows.ScrollIntoView(savedRows.SelectedItem);
        }
        return Task.CompletedTask;
    }

    private void InstallLogCommands()
    {
        InstallLogDrop();
        AddPage("Shortcuts", "\uE765", ShortcutGuide(), () =>
        {
            logPage = 2;
            return Task.CompletedTask;
        });
        void FocusSearch(TextBox input)
        {
            if (frame == null || opening) return;
            if (!watchingPage) GoTo(0);
            input.Focus(FocusState.Keyboard);
            input.SelectAll();
        }
        AddAccelerator(VirtualKey.O, VirtualKeyModifiers.Control, async () => await GuardAsync(PickLogAsync));
        AddAccelerator(VirtualKey.S, VirtualKeyModifiers.Control, async () => await GuardAsync(ExportPageAsync));
        AddAccelerator(VirtualKey.F5, VirtualKeyModifiers.None, async () =>
        {
            if (frame != null && !opening) await GuardAsync(() => ReadFrameAsync(new { op = "refresh" }));
        });
        AddAccelerator(VirtualKey.F, VirtualKeyModifiers.Control, () => FocusSearch(filter));
        AddAccelerator(VirtualKey.G, VirtualKeyModifiers.Control, () => FocusSearch(lineNumber));
        AddAccelerator(VirtualKey.F3, VirtualKeyModifiers.None, async () => await GuardAsync(() => MoveMatchAsync(1)));
        AddAccelerator(VirtualKey.F3, VirtualKeyModifiers.Shift, async () => await GuardAsync(() => MoveMatchAsync(-1)));
        AddAccelerator(VirtualKey.F4, VirtualKeyModifiers.None, () => { if (logPage < 2) DisplayDetails(!showDetails); });
        AddAccelerator(VirtualKey.D, VirtualKeyModifiers.Control, async () => await GuardAsync(ToggleBookmarkAsync));
        AddAccelerator(VirtualKey.C, VirtualKeyModifiers.Control | VirtualKeyModifiers.Shift, async () =>
        {
            var line = watchingPage ? frame?.Detail : logPage == 1 ? savedInspection : null;
            if (line != null) await GuardAsync(() => CopyLineAsync(line, line.Raw));
        });
        Root.KeyDown += async (_, args) =>
        {
            if (args.Handled || opening || hostDialog || FocusManager.GetFocusedElement(Root.XamlRoot) is TextBox { IsReadOnly: false } or ComboBox) return;
            if (args.Key == VirtualKey.Escape)
            {
                args.Handled = true;
                if (logPage == 2 || (!showDetails && !watchingPage)) GoTo(0);
                else DisplayDetails(false);
            }
            else if (watchingPage && frame != null && args.Key == VirtualKey.Space)
            {
                args.Handled = true;
                await GuardAsync(() => ReadFrameAsync(new { op = "pause" }));
            }
        };
        foreach (var list in new[] { logRows, savedRows })
        {
            list.DoubleTapped += (_, _) => DisplayDetails(true);
            list.PreviewKeyDown += async (_, args) =>
            {
                if (hostDialog || opening) return;
                if (args.Key is VirtualKey.Enter or VirtualKey.Escape)
                {
                    args.Handled = true;
                    if (args.Key == VirtualKey.Escape && !showDetails && !watchingPage) GoTo(0);
                    else DisplayDetails(args.Key == VirtualKey.Enter && !showDetails);
                    return;
                }
                if (!watchingPage || frame == null) return;
                Func<Task>? action = args.Key switch
                {
                    VirtualKey.Home => FirstMatchAsync,
                    VirtualKey.End => () => ReadFrameAsync(new { op = "follow" }),
                    VirtualKey.PageUp => () => ReadFrameAsync(new { op = "page", delta = -1 }),
                    VirtualKey.PageDown => () => ReadFrameAsync(new { op = "page", delta = 1 }),
                    VirtualKey.Up when logRows.SelectedIndex == 0 => () => MoveMatchAsync(-1),
                    VirtualKey.Down when logRows.SelectedIndex == logRows.Items.Count - 1 => () => MoveMatchAsync(1),
                    VirtualKey.Space => () => ReadFrameAsync(new { op = "pause" }),
                    _ => null
                };
                if (action == null) return;
                args.Handled = true;
                await GuardAsync(action);
            };
        }
    }

    private static ScrollViewer ShortcutGuide()
    {
        static Border Group(string title, params (string Key, string Action)[] commands)
        {
            var group = new StackPanel { Spacing = 10, Children = { Heading(title) } };
            foreach (var (key, action) in commands)
            {
                var shortcut = Caption(key);
                shortcut.TextWrapping = TextWrapping.Wrap;
                shortcut.VerticalAlignment = VerticalAlignment.Center;
                group.Children.Add(RustyUi.Cells((shortcut, 1), (new TextBlock { Text = action, TextWrapping = TextWrapping.Wrap }, 1.8)));
            }
            return Card(group);
        }
        var groups = RustyUi.Tiles(new FrameworkElement[]
        {
            Group("Source",
                ("Ctrl+O", "Open a local text log"),
                ("Ctrl+W", "Close the active log"),
                ("F5", "Reindex the file"),
                ("Space in list", "Pause or resume polling")),
            Group("Filter and find",
                ("Ctrl+F", "Filter by text, case, regex or level"),
                ("Esc in filter", "Reset all filters"),
                ("Ctrl+G", "Go to an original line number"),
                ("F3 / Shift+F3", "Next or previous match or bookmark")),
            Group("Navigate",
                ("Home / End", "First match or follow latest"),
                ("Page Up / Page Down", "Move between match pages"),
                ("F4 / Enter in list", "Toggle line details"),
                ("Ctrl+1 / Ctrl+2", "Switch between Log and Bookmarks")),
            Group("Keep and share",
                ("Ctrl+D", "Toggle a bookmark or remove a saved snapshot"),
                ("Ctrl+Shift+C", "Copy the raw display text"),
                ("Ctrl+S", "Export all matches on Log or all snapshots on Bookmarks"))
        }, 380, 2);
        var note = Caption("The log stays live on other pages unless you pause it.");
        note.TextWrapping = TextWrapping.Wrap;
        return new ScrollViewer
        {
            Content = new StackPanel { Spacing = 12, Padding = new(0, 0, 8, 8), Children = { groups, note } }
        };
    }
}
