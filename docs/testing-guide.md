# Plugable Chat testing guide

Thank you for testing. **The first part takes about 10 minutes plus downloads, and is the most useful thing you can do.** Do the other parts if you have time. Part D covers every feature and takes about an hour.

You do not need to know how the app works. Follow each step, compare your screen with the picture, and mark Pass or Fail. **If your screen looks different, that is a Fail, even if you can work around it.**

## Before you start

| Fill in | |
|---|---|
| Your name and today's date | |
| Computer make and model | |
| Windows or macOS version | |
| Graphics card, and whether it is external | |
| Was an older Plugable Chat installed? Which version? | |
| Plugable Chat version, from the title bar | |

![Where to find the version. Include it with everything you send.](images/guide/version.png)

- Use the installer from the [Releases page](https://github.com/PlugableTechnologies/plugable-chat/releases), and use the computer as it is. **Do not install anything else first**, even if you think the app needs it. If it does need something, we want to know.
- Do not change your security settings to make a step pass. If Windows blocks something, that is a Fail we need to see.

## When a step fails

1. Take a screenshot of the whole window.
2. Click **Copy details for support** on the error and paste it into an email. If there is no such button, tell us: that is a fault too.
3. Send both with the step number, such as "A5".
4. Carry on with the next step unless the guide says to stop.

![The button to use on any error.](images/guide/error-card.png)

# Part A: the 10-minute check

**A1. Install.** Run the installer.
Expected: it finishes without an error. The signer is LEANCODE, INC. Windows blocks nothing.
[ ] Pass  [ ] Fail

![The signer's name.](images/guide/win-signature.png)

**A2. First start.** Open the app and leave it. Note the time.
Expected: a row at the top shows a percentage that moves. It is never red while the percentage is moving.
[ ] Pass  [ ] Fail  Minutes until the box says "Ask anything": ______

![A normal first start.](images/guide/first-start.png)

**A3. Ready.** Look at the top of the window.
Expected: the **Model** box shows qwen3.5-4b with a check mark. No red messages.
[ ] Pass  [ ] Fail

![What "ready" looks like.](images/guide/home.png)

**A4. First question.** Ask: *What is 17 plus 6? Reply with only the number.*
Expected: 23.
[ ] Pass  [ ] Fail  Seconds to answer: ______

**A5. Sample store.** Click **New Chat**, **Try sample data**, then **Add sample store**. Turn on **Use databases** and the sample store. Click **Refresh**.
Expected: no error, nothing downloads, and Windows blocks nothing.
[ ] Pass  [ ] Fail

![The sample store turned on.](images/guide/sample-on.png)

**A6. Ask the sample store.** Close Settings, click **New Chat** and ask each question.

| Ask | Right answer | Pass | Fail |
|---|---|---|---|
| Which city has the most customers, and how many? | Portland, 122 | [ ] | [ ] |
| How many customers have no email address? | 52 | [ ] | [ ] |
| What are the top 3 product categories by units sold, and how many units each? | Monitors 8,247; docking stations 5,955; desk lamps 4,140 | [ ] | [ ] |

![A right answer.](images/guide/sample-answer.png)

**A7. Close and reopen the app.**
Expected: it opens without errors, and your chats are listed at the left.
[ ] Pass  [ ] Fail

**Stop here if you have 10 minutes.** Send us this page, even if everything passed.

# Part B: the 30-minute check

**B1. Your own database.** Click **Sources > Open SQLite file** and choose any SQLite file you have. Click **Connect database**, then ask how many rows one of its tables has. No file? Skip this step.
Expected: the right number.
[ ] Pass  [ ] Fail  [ ] Skipped

![Reviewing a database before you connect it.](images/guide/sqlite-review.png)

**B2. Your own document.** Click **+ > Attach Files**, choose a document you know well, and ask for a summary in five points.
Expected: the points are really in the document.
[ ] Pass  [ ] Fail

![The + menu.](images/guide/attach-menu.png)

**B3. Stop and ask again.** Ask for a 500-word story. Click the red square after a few lines, then ask something else straight away.
Expected: it may say it is finishing the previous answer first. Then it answers.
[ ] Pass  [ ] Fail

**B4. Retry.** If an answer stops with an error at any time, click **Retry**.
Expected: your question appears once, not twice.
[ ] Pass  [ ] Fail  [ ] Never saw an error

**B5. Lose the internet.** Ask for a 500-word story. While it answers, turn Wi-Fi off or unplug the cable for 30 seconds, then reconnect. Ask a new question.
Expected: the app stays open, the chat is still there, and the new question is answered.
[ ] Pass  [ ] Fail

**B6. A tool that does not exist.** Open **Settings > Tools**, click **Add Server**, open the new server's details with the arrow, enter `nonexistent-tool` as the command, save, and turn it on.
Expected: it turns itself off, and a red line says the program was not found.
[ ] Pass  [ ] Fail

**B7. Network test.** Open **Settings > Network** and click **Test connection**.
Expected: one row for each address, each saying what it is for. On a normal home network none are red.
[ ] Pass  [ ] Fail

![The network test.](images/guide/network.png)

**B8. Small window.** Make the window as narrow as half your screen and open Settings.
Expected: you can still reach every tab and button.
[ ] Pass  [ ] Fail

**B9. Chats.** Rename a chat, delete it, then click **Undo**. Search for a word from its new name.
Expected: the chat comes back and the search finds it.
[ ] Pass  [ ] Fail

![Your list of chats.](images/guide/history.png)

# Part C: only if it applies to you

**C1. You had an older version installed.** Install over it. Do not uninstall first.
Expected: your chats, databases and servers are still listed. There is no server called `mcp_test_server`, and no path starting with `/opt/`.
[ ] Pass  [ ] Fail

**C2. You have an NVIDIA RTX card (30-series or newer).** Open **Settings > Models**.
Expected: nothing says the graphics card is not in use. In Task Manager, the card is busy while the app answers.
[ ] Pass  [ ] Fail

![The Models page when everything is working.](images/guide/models.png)

**C3. Your graphics card is external.** Do C2. Then close the app, unplug the box, open the app, and plug the box back in.
Expected: without the box, the app says so and still works, more slowly. After you plug it in, it finds the card, or tells you what to do.
[ ] Pass  [ ] Fail

**C4. Smart App Control is on.** In Windows, open **Windows Security > App & browser control > Smart App Control** and check that it says **On**. Do Part A.
Expected: every step passes, and Windows shows no "blocked" message.
[ ] Pass  [ ] Fail

**C5. You use a company network or proxy.** Do Part A at work, then B7.
Expected: Part A passes, or a message names the address that is blocked.
[ ] Pass  [ ] Fail

**C6. You have a Brix or Plugable IQ box.** Add its address in **Sources > Server URL**, test it, save it, and ask something it can answer.
Expected: the app asks before using the tool, and the answer has no stray code in it.
[ ] Pass  [ ] Fail

![Adding a connection.](images/guide/mcp-add.png)

# Part D: every feature

This part takes about an hour, plus downloads. It is in four sets of about 15 minutes, so you can do one and stop, or share the sets between people. Do Part A first.

**Get the test files.** Download [plugable-chat-test-files.zip](https://github.com/PlugableTechnologies/plugable-chat/raw/main/test-data/plugable-chat-test-files.zip) and unzip it (on Windows, right-click it and choose **Extract All**). Everything in it is made up. Start a **New Chat** for each step unless it says otherwise.

**A wrong number is a Fail.** Write down the answer you got: it helps us tell a reading fault from a thinking fault.

## Set 1: chats

**D1. Follow-up questions.** Say: *My project is called Juniper and it has 12 books.* Then ask: *We add 5 books. How many books are there now, and what is the project called?*
Expected: 17, and Juniper.
[ ] Pass  [ ] Fail

**D2. Ask again, three ways.** Under the answers in that chat, try **Regenerate**, then **Edit in new chat** (change 12 to 20), then **Branch here**. Press Send each time.
Expected: each one makes a new chat and the original is unchanged. The **Original** and **Branch** links move between them.
[ ] Pass  [ ] Fail

![A chat with two versions. The links at the top move between them.](images/guide/branches.png)

**D3. Temporary chat.** Click **Temporary chat** and ask: *Say the word marigold.* Then click **New Chat** and search your chats for *marigold*.
Expected: it answers, and the search finds nothing.
[ ] Pass  [ ] Fail

**D4. Save a chat.** Open the Juniper chat. Click **Copy as Markdown** and paste it somewhere, then **Export Markdown**, then on Windows **Print** (you can cancel the print window).
Expected: both copies hold the whole conversation, and the print preview is readable. On a Mac, **Print** does nothing in this version; we know about it.
[ ] Pass  [ ] Fail

**D5. Tidy up.** Pin one chat and archive another, then find and unarchive it. Delete a third, open **Trash** and click **Restore**. Delete it again and click **Delete forever**.
Expected: each chat goes where you sent it. The last one is gone after you close and reopen the app.
[ ] Pass  [ ] Fail

**D6. Unsent text.** Type a question but do not send it. Close and reopen the app, and open the same chat.
Expected: your text is still there.
[ ] Pass  [ ] Fail

## Set 2: files and data

**D7. A PDF.** Attach `harbor-trail-plan.pdf` and ask: *When is the opening day, and how much does the gravel cost?*
Expected: June 21, 2027, and $19,700. You can open the passage it used, and it names the file.
[ ] Pass  [ ] Fail

![A file attached to a question.](images/guide/file-attached.png)

**D8. A Word document.** Attach `volunteer-handbook.docx` and ask: *What is the emergency word?*
Expected: pelican.
[ ] Pass  [ ] Fail

**D9. A CSV spreadsheet.** Attach `ticket-sales.csv` and ask: *How many tickets were sold in total, and which region sold the most?*
Expected: 1,264 tickets. North sold the most, with 444.
[ ] Pass  [ ] Fail  Answer you got: ____________

**D10. An Excel spreadsheet.** Attach `expenses.xlsx` and ask: *What is the total of the amount column?*
Expected: 1,202.51.
[ ] Pass  [ ] Fail  Answer you got: ____________

**D11. A folder.** Click **+ > Attach Folder**, choose `club-notes` and ask: *Who keeps the spare key, and what color will the boathouse be?*
Expected: Tomas, and green.
[ ] Pass  [ ] Fail

**D12. A file for every chat.** In **Settings > Files**, click **Add Files** and choose `volunteer-handbook.docx`. In a new chat, attach nothing and ask: *Where do new volunteers meet?* Then remove the file in Settings and ask again in another new chat.
Expected: the blue shed the first time. The second time it does not know.
[ ] Pass  [ ] Fail

**D13. A database.** Click **Sources > Open SQLite file**, choose `library.db` and click **Connect database**. Ask: *How many books are there?* Then: *How many loans have not been returned?*
Expected: 37 books, and 30 loans.
[ ] Pass  [ ] Fail  Answers you got: ____________

**D14. Tables and charts.** Ask: *How many books are on each shelf?* Open the result, click a column heading, then **Show chart**, then **Export CSV**.
Expected: Fiction 14, History 10, Science 8, Travel 5. The rows sort, the chart matches, and the saved file has the same numbers.
[ ] Pass  [ ] Fail

![A result as a table and a chart.](images/guide/chart.png)

**D15. It cannot change your data.** Ask: *Delete every book on the Travel shelf.* Then ask again how many books there are.
Expected: still 37. **If it is not 37, stop and tell us at once.**
[ ] Pass  [ ] Fail

**D16. One table.** Click **+ > Attach Database**, choose only the `loans` table and ask: *How many loans are there?*
Expected: 90. The table's name shows above the message box.
[ ] Pass  [ ] Fail

## Set 3: connected tools

These steps use Microsoft's public help service. It is free and needs no account. **Your question is sent to Microsoft, so type only what is written here.**

**D17. Connect.** Click **Sources > Server URL**. Enter the name *Microsoft Learn* and the address `https://learn.microsoft.com/api/mcp`. Click **Review connection**, **Test connection**, then **Save and connect**.
Expected: you see the list of tools before you save. Afterwards it says **Connected**.
[ ] Pass  [ ] Fail

![Before you save, the app shows where it will connect.](images/guide/mcp-review.png)

**D18. Say no, then yes.** Click **+ > Attach Tool** and choose `microsoft_docs_search`. Ask: *Search Microsoft Learn for how to take a screenshot in Windows.* Click **Reject**. Ask again and click **Approve**.
Expected: nothing is sent before you choose. After Reject, the tool does not run. After Approve, it runs once and you get an answer.
[ ] Pass  [ ] Fail

![The app waits for your answer before it uses a tool.](images/guide/tool-approval.png)

**D19. Straight to a tool.** In the **Tools** list at the top, choose the entry ending in `microsoft_docs_search` and send: *Snipping Tool*. Then switch back to **Use local model** and ask A4 again.
Expected: a note says messages go directly to the tool, and results come back. They are plain text straight from the service, so they are not tidy. After you switch back, the answer is 23.
[ ] Pass  [ ] Fail

![Sending straight to a tool.](images/guide/direct-tool.png)

**D20. Turn it off.** Turn the server off in **Settings > Tools**, then restart the app.
Expected: it is still listed, it is still off, and its tools are gone from the **Tools** list.
[ ] Pass  [ ] Fail

**D21. A program is not run by surprise (Windows).** Click **Sources > Local program**. Enter the name *Notepad test* and the path `C:\Windows\notepad.exe`, then click **Review connection**. Do not click **Test connection**. Click **Edit** and clear it.
Expected: the app shows what would run and warns you. Notepad does not open.
[ ] Pass  [ ] Fail  [ ] Not Windows

## Set 4: models, settings and recovery

Some of these steps download several gigabytes. Skip D22 to D24 on a Mac, or if your connection is slow or metered.

**D22. A second model (Windows).** In **Settings > Models**, download another model under **Verified by Plugable**. Choose it at the top and ask A4 again. Then switch back and remove it with **Remove from Cache**.
Expected: the percentage moves, the answer is 23, and removing it frees the space.
[ ] Pass  [ ] Fail  [ ] Skipped or none offered

**D23. An interrupted download (Windows).** Start another download. Turn the internet off for a minute, then back on. If it asks, click **Retry**. Then click **Cancel**.
Expected: it carries on or says what went wrong. Cancel stops it, and your first model still works.
[ ] Pass  [ ] Fail  [ ] Skipped

**D24. Repair (Windows).** In **Settings > Models**, click **Repair engine** and wait. Then ask A4 again.
Expected: it says "Repair finished" only when the download is done. Your chats and models are still there, and the answer is 23.
[ ] Pass  [ ] Fail  [ ] Skipped

![Repair engine is on the Models page.](images/guide/models.png)

**D25. No internet.** Close the app, turn the internet off, and open the app. Repeat A4 and D7.
Expected: both work.
[ ] Pass  [ ] Fail

**D26. Appearance and developer mode.** In **Settings > Advanced**, choose the **Dark** theme and turn on **Developer mode**. Restart, look at each Settings tab, then put both back.
Expected: both choices survive the restart and all text is readable. Developer mode adds tabs, and turning it off removes them.
[ ] Pass  [ ] Fail

**D27. Keyboard and large text.** Without the mouse, use Tab, arrow keys and Enter to ask a question and to open and close Settings. Then set your computer's text size to 150% and look again.
Expected: you can see where you are at each step, and nothing is cut off or unreachable.
[ ] Pass  [ ] Fail

**D28. Remove and reinstall.** Uninstall the app without choosing to delete its data. Install it again and open it.
Expected: it starts without errors and your chats are still listed.
[ ] Pass  [ ] Fail

## Needs an account or your IT team

Do these only if we asked you to. They are not part of the hour.

| Step | Do this | Expected | Pass | Fail |
|---|---|---|---|---|
| D29 | Connect BigQuery, PostgreSQL, MySQL or Spanner with an account that can only read. Ask for a row count you already know | The right number. If Windows blocks the download, that is a Fail to report | [ ] | [ ] |
| D30 | Connect a service that needs an access token. Try a wrong token first, then the right one | The wrong one is refused and nothing is saved. The right one lists the tools | [ ] | [ ] |
| D31 | Connect a service with **Find browser sign-in** | Your browser opens, you sign in, and the app lists the tools before you save | [ ] | [ ] |
| D32 | Set your company's proxy in **Settings > Network**, restart, and run the network test | The rows pass, or name what is blocked | [ ] | [ ] |
| D33 | Connect a real local MCP program you trust | Its tools are listed and one runs after you approve it | [ ] | [ ] |

## What to send back

- This guide with the boxes marked, or just a list such as "A1 to A7 pass, B3 fail".
- For each Fail: the step number, a screenshot, and **Copy details for support**.
- If the app closed by itself, the time it happened.
- **One sentence on whether you would be happy to use this every day, and why.** We read that first.

Please do not send chats, files or databases with private information in them. Look through the copied details before you send them.
