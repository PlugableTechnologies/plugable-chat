# Plugable Chat user guide

Plugable Chat answers questions with an AI model that runs on your own computer. You can ask it general questions, or let it look things up in your files, a database, or a connected service.

**Your data stays on your computer unless you connect something that sends it elsewhere.** A connected service can receive your question and any data included in the request, so check where a request is going before you approve it.

**In a hurry?** Install the app (section 1), wait for the first start to finish (section 2), then try the sample store (section 5). Plan for about 20 minutes, most of it downloading.

## What you need

| | Windows | Mac |
|---|---|---|
| Computer | Windows 11, or Windows 10 (64-bit) | Apple Silicon (M1 or newer), macOS 26 or later |
| Graphics | NVIDIA RTX 30-series or newer for full speed. Without one, the app can use the processor, which is much slower | Built in |
| Free disk space | About 6 GB | About 4 GB |
| Internet | Needed for the first start, and for services you connect | Same |

## 1. Install the app

### Windows

1. Open the [Releases page](https://github.com/PlugableTechnologies/plugable-chat/releases) and download the file ending in `_x64-setup.exe`. If your IT department installs software for you, give them the `.msi` file instead.
2. Right-click the downloaded file and choose **Properties**, then **Digital Signatures**. The signer should be **LEANCODE, INC.** Do not run a file with any other signer.
3. Double-click the file and approve the Windows administrator prompt.
4. Open **Start** and choose **plugable-chat**.

![The Digital Signatures tab shows who signed the installer. Check the name before you run it.](images/guide/win-signature.png)

If Windows says "Windows protected your PC", choose **More info**, check that the publisher is LEANCODE, INC., then choose **Run anyway**.

### Mac

1. Download the file ending in `_aarch64.dmg` from the [Releases page](https://github.com/PlugableTechnologies/plugable-chat/releases).
2. Open it and drag **plugable-chat** onto the **Applications** folder.
3. Open **plugable-chat** from Applications.

![Drag the app onto the Applications folder.](images/guide/mac-install.png)

### Updating and removing

Install a newer version over the old one. Your chats, databases and connections are kept.

To remove the app on Windows, open **Settings > Apps > Installed apps**, find **plugable-chat** and choose **Uninstall**. On a Mac, drag it from Applications to the Trash.

## 2. The first start takes a few minutes

The first time it opens, the app downloads an AI model, and on Windows the parts that let the model use your graphics card. **Leave the app open.** A row at the top shows what is downloading and how far it has got.

![First start. 1: what is downloading. You can already type a question or connect data.](images/guide/first-start.png)

You are ready when the **Model** box shows a model name with a check mark and the message box says **Ask anything**.

![Ready to use. 1: the model. 2: where you type. 3: start a new chat. 4: connect data and tools. 5: Settings.](images/guide/home.png)

Later starts are quicker because nothing needs downloading. On Windows, a start can still take several minutes on a slow disk while the graphics files are checked.

## 3. Ask a question

1. Click the message box, type your question and press **Enter**, or click the round button at the right.
2. The answer appears as it is written. To stop it, click the red square.
3. Click **New Chat** for a new subject. The app remembers earlier messages in the same chat, so a fresh chat keeps answers focused.

![A question and its answer. 1: copy the text. 2: ask again. 3: change your question and try it in a new chat.](images/guide/answer.png)

**Check anything important.** AI models can be wrong and still sound certain. When an answer comes from your data, check the table shown with it (section 5).

## 4. Use your own files

Choose **Analyze a file** on the start screen, or click **+** beside the message box.

![The + menu. 1: files. 2: a whole folder. 3: a table from a database. 4: a tool from a connected service.](images/guide/attach-menu.png)

- You can attach text, Markdown, JSON, PDF and Word (.docx) files, and CSV or Excel spreadsheets. You can also drag a file onto the chat, then choose **Review and attach files**.
- For questions about an Excel file, attach the file itself. Excel files inside an attached folder are skipped.
- To use the same files in every chat, add them in **Settings > Files**.
- The number on the **+** button shows how many items are attached. Click **Clear** to remove them.
- Then ask your question, for example "Summarize this in five points."

![A file attached to a question. 1: one item is attached. 2: remove it.](images/guide/file-attached.png)

## 5. Try the sample store

The app includes a small made-up online store: 400 customers and 5,000 orders. Use it to see how the app answers from data, and to check it gives the right numbers. Nothing extra is downloaded.

1. On the start screen, click **Try sample data**.
2. Click **Add sample store**.

![1: add the sample store.](images/guide/sample-add.png)

3. Turn on **Use databases**, then turn on the sample store.
4. Click **Refresh**. The app reads the list of tables.

![1: allow databases. 2: turn on the sample store. 3: read its tables.](images/guide/sample-on.png)

5. Close Settings, click **New Chat** and ask one of these:

| Ask | The right answer |
|---|---|
| How many orders are in the orders table? | 5,000 |
| Which city has the most customers, and how many? | Portland, 122 |
| How many customers have no email address? | 52 |
| What are the top 3 product categories by units sold, and how many units each? | Monitors 8,247; docking stations 5,955; desk lamps 4,140 |

![The sample answer, with the table it came from. 1: click this line to see the lookup.](images/guide/sample-answer.png)

**See where a number came from.** The table the app got back is shown with the answer. Click the small gray line **Used 1 tool** to see the lookup it ran. If the answer and the table disagree, trust the table and ask again.

Click a column heading to sort the table, **Show chart** to draw it, or **Export CSV** to save it for a spreadsheet.

![The same result as a table and a chart.](images/guide/chart.png)

![The lookup behind the answer.](images/guide/sample-lookup.png)

## 6. Use your own database

### A SQLite file on your computer

1. Click **Sources** at the lower left, then **Open SQLite file**.
2. Choose the file. The app shows its name and tables.
3. Click **Connect database**.

![1: open a SQLite file. 2: other databases. 3: files used in every chat.](images/guide/sources.png)

![Check the name and the tables before you connect.](images/guide/sqlite-review.png)

The app only reads the file. It cannot change it. If you later move or delete the file, the app tells you it was not found; open it again from its new place.

### BigQuery, PostgreSQL, MySQL or Spanner

Choose **Sources > Connect a database**. These use a Google program, the Database Toolbox. On Windows it is installed with Plugable Chat. On Mac and Linux the app offers to download it. SQLite files do not need it.

Use a database account that can only read. The account decides what the app is able to see.

## 7. Connect a service

Plugable Chat can use tools from services that support MCP, a common way for AI apps to connect to other software. Your administrator or the service's own help page will give you the address.

1. Click **Sources**, then under **Add a connection** choose **Server URL**.
2. Enter a name and the address, then click **Review connection**.
3. If the service needs you to sign in, click **Find browser sign-in**, or paste the access token you were given.
4. Click **Test connection** and look through the tools it lists.
5. Click **Save and connect** if you recognize them.

![1: a name you will recognize. 2: the address. 3: check it before anything is sent.](images/guide/mcp-add.png)

![Nothing is saved yet. 1: sign in. 2: or paste a token. 3: test it.](images/guide/mcp-review.png)

Choose **Local program** only for software you trust: testing it runs it on your computer.

**The app asks before it uses a tool.** Read which service and tool it names, and what will be sent, before you approve.

![Approving a tool. Check the server and the details first.](images/guide/tool-approval.png)

**To send a message straight to a tool,** choose the tool in the **Tools** list at the top. The AI model is not used, so this works even while it is downloading. Choose **Use local model** to switch back.

![Sending straight to a tool.](images/guide/direct-tool.png)

## 8. Find, tidy and share your chats

Your chats are listed at the left, on this computer only.

![1: search your chats. 2: a chat that is not kept. 3: chats you archived. 4: rename, pin or delete a chat.](images/guide/history.png)

| To | Do this |
|---|---|
| Find a chat | Type in **Search chats** |
| Rename, pin or delete one | Point at it and click **...** |
| Hide one without deleting it | Open it and click **Archive chat** |
| Get a deleted chat back | Click **Undo**, or open **Trash** and click **Restore** |
| Delete one for good | In **Trash**, click **Delete forever**. This cannot be undone |
| Save or print one | Click **Export Markdown** or **Print** below the chat. On a Mac, **Print** does nothing in this version: export the chat and print that file |
| Try a question another way | Under a message, click **Edit in new chat**, **Regenerate** or **Branch here**. The original chat is kept |
| Ask something you do not want kept | Click **Temporary chat** |

A temporary chat stays out of your history and search. A service you use in it can still keep its own record.

## 9. Choose a different model

The app starts with **qwen3.5-4b**, the model we test most. You rarely need another.

**On a Mac** there is one built-in model and nothing to choose, so skip this section.

1. Click **Settings**, then **Models**.
2. Models under **Verified by Plugable** have been tested by us. The others may be slow, give poor answers, or not load.
3. Click **Download**, wait for it to finish, then choose the model in the **Model** box at the top.

![1: models we have tested. 2: search the list. 3: repair the AI engine.](images/guide/models.png)

If you pick one we have not tested, a note says so and names the one to use instead.

## 10. If something goes wrong

**Every error has a "Copy details for support" button.** Click it and paste the result into your email to us. It includes the app's version, so we can find the cause sooner.

![An error. 1: try again. 2: copy the details for us.](images/guide/error-card.png)

| What you see | What to do |
|---|---|
| The first start seems stuck | Look at the percentage in the top row. If it is moving, wait. If it stops for several minutes, click **Retry** |
| "Finishing the previous answer first..." | Wait. Your new question runs as soon as the last one stops |
| "The previous answer has not stopped yet" | Wait a minute and click **Retry**. If it comes back, restart the app |
| An answer stopped partway | Click **Retry**. Your question is sent again, once |
| "Could not read this database" | Read the reason under it. If the file moved, open it again in **Sources** |
| The internet dropped during an answer | Your chat is saved. Reconnect and click **Retry**. If a tool was running, check whether it finished first |
| Answers are very slow on Windows | Open **Settings > Models**. If it says the graphics card is not in use, click **Retry GPU setup** |
| The app keeps stopping | Open **Settings > Models** and click **Repair engine**. Your chats and models are kept. It downloads the graphics parts again |
| Downloads fail at work | Open **Settings > Network** and click **Test connection**. Send your IT team the rows shown in red |
| An answer on Windows starts with notes such as "The user asked..." | The model is showing its working. The answer is at the end, and the table above it shows where it came from |
| The number in an answer looks wrong | Compare it with the table shown under it (section 5) |

![Settings > Network. Each row is an address the app needs, and what for.](images/guide/network.png)

To see which version you have, look at the title bar.

![The version is in the title bar.](images/guide/version.png)

## 11. What we have and have not tested

| | Status |
|---|---|
| Windows with an NVIDIA graphics card | Tested with this version on a professional card (NVIDIA A10G), before signing: install and uninstall, eight questions about the sample store, a crash, an interrupted download and a lost network connection all passed |
| Windows consumer RTX cards and external graphics boxes | Tried by our testers. Not part of our automatic tests |
| Windows with no graphics card | Install, start and database reading are tested automatically |
| Windows with Smart App Control on | Not yet checked with this version. |
| Mac with Apple Silicon | Tested with this version on one Mac, before signing: chat, the sample store, a connected tool server and a 30-minute run of 581 questions all passed |
| Linux | Preview. Built, but not yet run by us |
| Older NVIDIA cards (RTX 20-series, Tesla T4 and earlier) | Not supported |
