using System.Text.Json;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Documents;
using Microsoft.UI.Xaml.Input;
using Microsoft.UI.Xaml.Media;
using Windows.System;

namespace RustyPreview;

public sealed partial class MainWindow
{
    private sealed record LogRow(long Number, string Level, string Excerpt, bool Pending, bool Marked, int Start, int Length);
    private sealed record Inspection(long Number, string Level, long Offset, long Bytes, bool Clipped, bool Lossy, bool Pending, string Raw, string? Json);
    private sealed record Frame(long Generation, string Path, long Bytes, long Position, long Total, long Matches,
        long Clipped, bool Partial, long First, long Selected, bool Follow, bool Paused, bool Scanning, LogRow[] Rows,
        Inspection? Detail, string? Notice, int Bookmarks);
    private sealed record SavedLine(long Generation, string Path, LogRow Row, bool Current);
    private static readonly JsonSerializerOptions LogJson = new(JsonSerializerDefaults.Web);
    private readonly SemaphoreSlim logGate = new(1, 1);
    private readonly DispatcherTimer watch = new();
    private readonly TextBox filter = new() { PlaceholderText = "Filter lines…", MaxLength = 512, IsSpellCheckEnabled = false };
    private readonly CheckBox matchCase = new() { Content = "Case" };
    private readonly CheckBox regex = new() { Content = "Regex" };
    private readonly ComboBox severity = new() { Width = 115 };
    private readonly TextBlock sourceName = Caption("Open a local UTF-8 log to start following writes.");
    private readonly TextBlock scanStatus = Caption("No file open");
    private readonly ProgressBar scanProgress = new() { Maximum = 1, Visibility = Visibility.Collapsed };
    private readonly TextBox lineNumber = new() { PlaceholderText = "Line #", Width = 104, MaxLength = 18 };
    private readonly TextBlock pageStatus = Caption("");
    private readonly ListView logRows = new();
    private readonly ContentControl logDetail = DetailHost();
    private readonly ListView savedRows = new();
    private readonly ContentControl savedDetail = DetailHost();
    private readonly TextBlock savedStatus = Caption("Bookmarks stay in memory for this session.");
    private readonly Button previous = IconButton("\uE76B", "Previous page");
    private readonly Button next = IconButton("\uE76C", "Next page");
    private readonly Button pause = new() { Content = "Pause" };
    private readonly Button follow = new() { Content = "Follow" };
    private readonly Grid logBody = new() { RowSpacing = 10 };
    private readonly ContentControl liveControls = new()
    {
        HorizontalContentAlignment = HorizontalAlignment.Stretch,
        VerticalContentAlignment = VerticalAlignment.Stretch
    };
    private readonly Border welcome = Card(new StackPanel { Spacing = 12, Children =
    {
        Heading("Follow a local log"),
        new TextBlock { Text = "Open or drop one local UTF-8 log to index it in pages. Filter by text, regex or severity, then select a matching line to inspect it.", TextWrapping = TextWrapping.Wrap },
        Caption("Read-only  ·  No uploads  ·  Bookmarks live in memory until you close the app")
    }});
    private Frame? frame;
    private SavedLine[] marks = [];
    private bool painting, retrying, pickingExport, opening, marking, preferJson;
    private int logPage;
    private bool watchingPage => logPage == 0;
    private int bookmarkCount;

    private static ContentControl DetailHost() => new() { HorizontalContentAlignment = HorizontalAlignment.Stretch };

    private static StackPanel Across(params UIElement[] items)
    {
        var panel = new StackPanel { Orientation = Orientation.Horizontal, Spacing = 8 };
        foreach (var item in items) panel.Children.Add(item);
        return panel;
    }

    private Grid Split(ListView list, ContentControl detail)
    {
        var split = new Grid { ColumnSpacing = 12 };
        split.ColumnDefinitions.Add(new() { Width = new GridLength(6, GridUnitType.Star) });
        split.ColumnDefinitions.Add(new() { Width = new GridLength(4, GridUnitType.Star), MinWidth = 282 });
        split.Children.Add(list);
        var card = Card(new ScrollViewer { Content = detail });
        Grid.SetColumn(card, 1);
        split.Children.Add(card);
        detailPanels.Add((split.ColumnDefinitions[1], card));
        return split;
    }

    private static void Place(Grid panel, FrameworkElement item, bool fill = false)
    {
        Grid.SetRow(item, panel.RowDefinitions.Count);
        panel.RowDefinitions.Add(fill ? new RowDefinition() : new RowDefinition { Height = GridLength.Auto });
        panel.Children.Add(item);
    }

    private void BuildPages()
    {
        ReceivePathsAsync = paths => OpenLogAsync(paths, paused: true);
        CanClosePreviewAsync = async () =>
        {
            if (exporting || pickingExport) { Notify("Finish or cancel the export before closing."); return false; }
            if (opening || marking) { Notify("Wait for the current operation to finish."); return false; }
            return bookmarkCount == 0 || await ConfirmAsync("Discard bookmarks?", "Session snapshots are not saved automatically. Export them first if you need to keep them.", "Discard");
        };
        AutomationProperties.SetName(filter, "Filter lines");
        AutomationProperties.SetName(severity, "Log level");
        AutomationProperties.SetName(lineNumber, "Original line number");
        AutomationProperties.SetName(logRows, "Matching log lines");
        AutomationProperties.SetName(savedRows, "Bookmarked lines");
        var open = ActionButton("Open log…", PickLogAsync, true);
        var refresh = ActionButton("Refresh", () => ReadFrameAsync(new { op = "refresh" }));
        var close = ActionButton("Close log", CloseLogAsync);
        close.KeyboardAccelerators.Add(new KeyboardAccelerator { Key = VirtualKey.W, Modifiers = VirtualKeyModifiers.Control });
        pause.Click += async (_, _) => await GuardAsync(() => ReadFrameAsync(new { op = "pause" }));
        follow.Click += async (_, _) => await GuardAsync(() => ReadFrameAsync(new { op = "follow", enabled = frame?.Follow != true }));
        var source = Row(new FontIcon { Glyph = "\uE8A5", FontSize = 16 }, sourceName, Across(pause, follow, refresh, close));
        var actions = Across(matchCase, regex, severity, ActionButton("Apply", FilterAsync, true),
            ActionButton("Reset", ResetFilterAsync));
        var filters = Row(new FontIcon { Glyph = "\uE71C", FontSize = 16 }, filter, actions);
        filter.TextChanging += (_, _) => QueueFilter();
        severity.SelectionChanged += (_, _) => QueueFilter();
        regex.Click += (_, _) => QueueFilter();
        matchCase.Click += (_, _) => QueueFilter();
        filterDelay.Tick += async (_, _) => await GuardAsync(FilterAsync);
        filter.KeyDown += async (_, e) =>
        {
            if (e.Key != VirtualKey.Enter && e.Key != VirtualKey.Escape) return;
            e.Handled = true;
            await GuardAsync(async () =>
            {
                if (e.Key == VirtualKey.Escape) await ResetFilterAsync();
                else if (filterPending) await FilterAsync();
                else await MoveMatchAsync(1);
                if (watchingPage && !filterPending) logRows.Focus(FocusState.Keyboard);
            });
        };
        lineNumber.KeyDown += async (_, e) =>
        {
            if (e.Key == VirtualKey.Escape) { e.Handled = true; lineNumber.Text = ""; logRows.Focus(FocusState.Keyboard); return; }
            if (e.Key != VirtualKey.Enter) return;
            e.Handled = true;
            await GuardAsync(JumpAsync);
        };
        previous.Click += async (_, _) => await GuardAsync(() => ReadFrameAsync(new { op = "page", delta = -1 }));
        next.Click += async (_, _) => await GuardAsync(() => ReadFrameAsync(new { op = "page", delta = 1 }));
        var first = IconButton("\uE892", "First match (Home)");
        var last = IconButton("\uE893", "Last match and follow (End)");
        first.Click += async (_, _) => await GuardAsync(FirstMatchAsync);
        last.Click += async (_, _) => await GuardAsync(() => ReadFrameAsync(new { op = "follow" }));
        var pager = Row(Across(first, previous, next, last), pageStatus, Across(lineNumber, ActionButton("Go", JumpAsync)));
        pageStatus.VerticalAlignment = VerticalAlignment.Center;
        Place(logBody, source);
        Place(logBody, filters);
        Place(logBody, scanStatus);
        Place(logBody, scanProgress);
        Place(logBody, Split(logRows, logDetail), true);
        Place(logBody, pager);
        Place(logBody, ExportBar(false));
        logRows.SelectionChanged += async (_, _) =>
        {
            if (painting || frame == null || logRows.SelectedIndex < 0) return;
            var move = new { op = "select", generation = frame.Generation, ordinal = frame.First + logRows.SelectedIndex };
            await GuardAsync(() => ReadFrameAsync(move));
        };
        EmptyLog();
        welcome.VerticalAlignment = VerticalAlignment.Top;
        liveControls.Content = logBody;
        AddPage("Log", "\uE8A5", new Grid { Children = { liveControls, welcome } }, async () =>
        {
            logPage = 0;
            if (severity.ItemsSource == null)
            {
                severity.ItemsSource = (await CallAsync(new { op = "levels" })).Deserialize<string[]>();
                severity.SelectedIndex = 0;
            }
            if (frame != null) await ReadFrameAsync(new { op = "view" });
        }, Across(DetailsButton(), open));
        var saved = new Grid { RowSpacing = 12 };
        Place(saved, savedStatus);
        Place(saved, Split(savedRows, savedDetail), true);
        Place(saved, ExportBar(true));
        savedRows.SelectionChanged += async (_, _) =>
        {
            if (!painting) await GuardAsync(ShowSavedAsync);
        };
        AddPage("Bookmarks", "\uE8A4", saved, async () =>
        {
            logPage = 1;
            await LoadSavedAsync();
        }, DetailsButton());
        InstallLogCommands();
        watch.Tick += async (_, _) =>
        {
            watch.Stop();
            if (frame != null && logGate.CurrentCount > 0) await GuardAsync(() => ReadFrameAsync(new { op = "watch" }, polling: true));
        };
        exportTimer.Tick += async (_, _) => await GuardAsync(ExportProgressAsync);
    }

    private void EmptyLog()
    {
        frame = null;
        watch.Stop();
        logBody.Visibility = Visibility.Collapsed;
        welcome.Visibility = Visibility.Visible;
        logRows.Items.Clear();
        sourceName.Text = "Open a local UTF-8 log to start following writes.";
        scanStatus.Text = "No file open  ·  Nothing is uploaded. Bookmarks are session-only.";
        pageStatus.Text = "";
        scanProgress.Visibility = Visibility.Collapsed;
        logDetail.Content = new TextBlock { Text = "Select a matching line to see its text, level, byte position and any embedded JSON.", TextWrapping = TextWrapping.Wrap };
    }

    private async Task CloseLogAsync()
    {
        if (opening || marking || exporting || pickingExport) { Notify("Finish the operation before closing the source."); return; }
        if (!await CanClearLogFiltersAsync()) return;
        watch.Stop();
        await logGate.WaitAsync();
        try
        {
            await CallAsync(new { op = "close" });
            ClearFilters();
            EmptyLog();
        }
        finally { logGate.Release(); }
    }

    private async Task JumpAsync()
    {
        string target = lineNumber.Text;
        if (!long.TryParse(target, out long number) || number < 1) throw new ArgumentException("Enter a positive line number.");
        if (filterPending) await FilterAsync();
        if (filterPending || opening || !watchingPage || lineNumber.Text != target) return;
        await ReadFrameAsync(new { op = "line", number });
        if (watchingPage && lineNumber.Text == target)
        {
            lineNumber.Text = "";
            logRows.Focus(FocusState.Keyboard);
        }
    }

    private readonly DispatcherTimer filterDelay = new() { Interval = TimeSpan.FromMilliseconds(260) };
    private bool filterPending;
    private int filterRevision;

    private void QueueFilter()
    {
        if (painting || frame == null || opening) return;
        filterRevision++;
        filterPending = true;
        watch.Stop();
        filterDelay.Stop();
        filterDelay.Start();
        scanStatus.Text = "Filter changed. Showing previous matches until applied.";
    }

    private async Task FilterAsync()
    {
        filterDelay.Stop();
        if (frame == null || opening) return;
        int revision = ++filterRevision;
        filterPending = true;
        try
        {
            await ReadFrameAsync(new { op = "filter", text = filter.Text, @case = matchCase.IsChecked == true,
                regex = regex.IsChecked == true, severity = severity.SelectedIndex });
        }
        catch (PreviewException) when (revision != filterRevision) { return; }
        catch (PreviewException)
        {
            scanStatus.Text = "Filter not applied. Showing previous matches until you correct or reset the filter.";
            throw;
        }
        if (revision == filterRevision)
        {
            filterPending = false;
            ArmWatch();
        }
    }

    private void ClearFilters()
    {
        filterDelay.Stop();
        filterRevision++;
        filterPending = false;
        painting = true;
        try
        {
            matchCase.IsChecked = regex.IsChecked = false;
            filter.Text = lineNumber.Text = "";
            severity.SelectedIndex = 0;
        }
        finally { painting = false; }
    }

    private Task ResetFilterAsync() { ClearFilters(); return FilterAsync(); }

    private void ArmWatch()
    {
        watch.Stop();
        if (frame == null || pickingExport || opening || filterPending || (frame.Paused && !frame.Scanning)) return;
        watch.Interval = TimeSpan.FromMilliseconds(retrying ? 1600 : frame.Scanning ? 70 : 650);
        watch.Start();
    }

    private async Task ReadFrameAsync(object request, bool reset = false, bool polling = false)
    {
        watch.Stop();
        await logGate.WaitAsync();
        try
        {
            var response = await CallAsync(request);
            if (response.TryGetProperty("same", out _)) return;
            var state = response.Deserialize<Frame>(LogJson) ?? throw new InvalidDataException("No log frame was returned.");
            if (reset) ClearFilters();
            retrying = false;
            bookmarkCount = state.Bookmarks;
            bool changedSource = frame?.Generation != state.Generation;
            PaintLog(state);
            frame = state;
            if (changedSource && logPage == 1 && !opening) await ShowSavedAsync();
        }
        catch (PreviewException error) when (polling)
        {
            retrying = true;
            scanStatus.Text = error.Message;
            if (error.Disconnected) EmptyLog();
        }
        finally { logGate.Release(); ArmWatch(); }
    }

    private static Grid LineItem(LogRow row)
    {
        var number = Caption($"{(row.Marked ? "★ " : "")}{row.Number:N0}{(row.Pending ? "…" : "")}");
        number.Width = 78;
        number.VerticalAlignment = VerticalAlignment.Center;
        var text = new TextBlock { FontFamily = new FontFamily("Cascadia Mono, Consolas"), TextTrimming = TextTrimming.CharacterEllipsis };
        if (row.Length > 0)
        {
            text.Inlines.Add(new Run { Text = row.Excerpt[..row.Start] });
            text.Inlines.Add(new Run { Text = row.Excerpt.Substring(row.Start, row.Length), FontWeight = Microsoft.UI.Text.FontWeights.Bold, TextDecorations = Windows.UI.Text.TextDecorations.Underline });
            text.Inlines.Add(new Run { Text = row.Excerpt[(row.Start + row.Length)..] });
        }
        else text.Text = row.Excerpt.Length == 0 ? "(empty line)" : row.Excerpt;
        var item = Row(number, text, Caption(row.Level));
        item.Margin = new(0, 5, 0, 5);
        AutomationProperties.SetName(item, $"Line {row.Number}, {row.Level}: {row.Excerpt}");
        return item;
    }

    private void PaintLog(Frame state)
    {
        logBody.Visibility = Visibility.Visible;
        welcome.Visibility = Visibility.Collapsed;
        sourceName.Text = state.Path;
        ToolTipService.SetToolTip(sourceName, state.Path);
        pause.Content = state.Paused ? "Resume" : "Pause";
        follow.Content = state.Follow ? "Stop following" : "Follow";
        scanStatus.Text = $"{(state.Scanning ? "Indexing" : state.Paused ? "Paused" : state.Follow ? "Following" : "Live")}  ·  {state.Matches:N0} matches / {state.Total:N0} lines  ·  {state.Position:N0} / {state.Bytes:N0} bytes" +
            (state.Partial ? "  ·  Last line partial" : "") +
            (state.Clipped > 0 ? $"  ·  {state.Clipped:N0} clipped" : "");
        ToolTipService.SetToolTip(scanStatus, scanStatus.Text + "\nLines longer than 256 KiB are searched and displayed through that limit. Export preserves the original bytes.");
        scanProgress.Visibility = ShowIf(state.Scanning);
        scanProgress.Value = (double)state.Position / Math.Max(1, state.Bytes);
        previous.IsEnabled = state.First > 0;
        next.IsEnabled = state.First + state.Rows.Length < state.Matches;
        pageStatus.Text = state.Matches == 0 ? "No matching lines" : $"Matches {state.First + 1:N0}–{state.First + state.Rows.Length:N0} of {state.Matches:N0}";
        painting = true;
        try
        {
            if (frame == null || !frame.Rows.SequenceEqual(state.Rows))
            {
                logRows.Items.Clear();
                foreach (var row in state.Rows) logRows.Items.Add(LineItem(row));
            }
            if (state.Rows.Length > 0 && (logRows.SelectedIndex != state.Selected - state.First || state.Follow))
            {
                logRows.SelectedIndex = (int)(state.Selected - state.First);
                logRows.ScrollIntoView(logRows.SelectedItem);
            }
        }
        finally { painting = false; }
        if (state.Detail is Inspection line)
        {
            bool marked = state.Rows[(int)(state.Selected - state.First)].Marked;
            if (frame?.Generation != state.Generation || frame.Detail != line ||
                frame.Rows[(int)(frame.Selected - frame.First)].Marked != marked)
            {
                var toggle = ActionButton(marked ? "Unbookmark" : "Bookmark", ToggleBookmarkAsync);
                logDetail.Content = InspectionPane(line, toggle);
            }
        }
        else logDetail.Content = Caption(state.Scanning ? "Indexing…" : "No matching lines.");
        if (state.Notice != null) Notify(state.Notice);
    }

    private StackPanel InspectionPane(Inspection line, Button action)
    {
        var pane = new StackPanel { Spacing = 9 };
        pane.Children.Add(Heading($"Line {line.Number:N0}  ·  {line.Level}"));
        pane.Children.Add(Caption($"Offset {line.Offset:N0}  ·  {line.Bytes:N0} bytes" + (line.Pending ? "  ·  Partial" : "")));
        if (line.Clipped || line.Lossy)
            pane.Children.Add(new TextBlock { TextWrapping = TextWrapping.Wrap, Text = "Displayed text is incomplete. Export this line to keep all original bytes." });
        var json = new CheckBox { Content = "JSON", IsChecked = preferJson };
        AutomationProperties.SetName(json, "Show formatted JSON");
        var viewer = new TextBox { TextWrapping = TextWrapping.Wrap, AcceptsReturn = true, IsReadOnly = true,
            IsSpellCheckEnabled = false, FontFamily = new FontFamily("Cascadia Mono, Consolas"), Height = 200 };
        AutomationProperties.SetName(viewer, "Selected line");
        string Displayed() => json.IsChecked == true && line.Json != null ? line.Json : line.Raw;
        var controls = new Grid();
        void Render() => ShowDetailPage(Displayed(), viewer, controls);
        json.Click += (_, _) => { preferJson = json.IsChecked == true; Render(); };
        Render();
        if (line.Json is string formatted)
            pane.Children.Add(Row(json, new Grid(), ActionButton("Copy JSON", () => CopyLineAsync(line, formatted))));
        pane.Children.Add(viewer);
        pane.Children.Add(controls);
        var copy = ActionButton("Copy raw", () => CopyLineAsync(line, line.Raw));
        pane.Children.Add(Across(copy, action));
        return pane;
    }

    private async Task LoadSavedAsync()
    {
        int index = Math.Max(0, savedRows.SelectedIndex);
        marks = (await CallAsync(new { op = "bookmarks" })).Deserialize<SavedLine[]>(LogJson) ?? [];
        if (lastBookmark is { } latest)
        {
            int added = Array.FindIndex(marks, mark => (mark.Generation, mark.Row.Number) == latest);
            if (added >= 0) index = added;
            lastBookmark = null;
        }
        bookmarkCount = marks.Length;
        savedStatus.Text = $"{marks.Length:N0} of 500 snapshots  ·  16 MiB limit  ·  In memory until you close";
        painting = true;
        try
        {
            savedRows.Items.Clear();
            foreach (var mark in marks)
                savedRows.Items.Add(new StackPanel { Children = { LineItem(mark.Row), Caption(mark.Path) } });
            savedRows.SelectedIndex = Math.Min(index, marks.Length - 1);
            if (savedRows.SelectedItem != null) savedRows.ScrollIntoView(savedRows.SelectedItem);
        }
        finally { painting = false; }
        await ShowSavedAsync();
    }

    private async Task ShowSavedAsync()
    {
        int index = savedRows.SelectedIndex;
        savedInspection = null;
        if (index < 0 || index >= marks.Length)
        {
            savedDetail.Content = new TextBlock { Text = "Bookmark a line in Log to keep a snapshot here, even if the file is rotated.", TextWrapping = TextWrapping.Wrap };
            return;
        }
        var saved = marks[index];
        long generation = saved.Generation, number = saved.Row.Number;
        savedDetail.Content = Caption("Reading snapshot…");
        var response = await CallAsync(new { op = "saved", generation, number });
        if (savedRows.SelectedIndex != index || index >= marks.Length || marks[index] != saved ||
            response.Deserialize<Inspection>(LogJson) is not Inspection detail) return;
        savedInspection = detail;
        var pane = InspectionPane(detail, ActionButton("Remove", ToggleBookmarkAsync));
        if (frame?.Generation == generation) pane.Children.Add(ActionButton("Show in log", async () =>
        {
            if (!await CanClearLogFiltersAsync()) return;
            await ReadFrameAsync(new { op = "reveal", generation, number }, reset: true);
            GoTo(0);
        }));
        savedDetail.Content = pane;
    }

    partial void OnPreviewClosed()
    {
        watch.Stop();
        filterDelay.Stop();
        exportTimer.Stop();
    }
}
