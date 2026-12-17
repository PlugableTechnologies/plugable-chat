# Plugable Chat user guide

This guide covers installing the app and asking questions about the built-in demo database. It uses only the app's windows and
buttons. Steps are marked **Tested** when they were checked on a real Windows machine with an NVIDIA A10G graphics card, and
**Not yet tested** when the steps come from the app's design and have not been checked on a real machine.

Plugable Chat runs the AI model on your own computer. A connected service can receive questions, file contents or other data included in a tool request. Check the destination before sending or approving a request.
(An internet connection is needed the first time to download the model and graphics components.)

## 1. Install on Windows

**Tested.**

1. Download `plugable-chat_<version>_x64-setup.exe` from the [Releases page](https://github.com/PlugableTechnologies/plugable-chat/releases).
   Your IT department may prefer the `.msi` file; it installs the same app.
2. Right-click the file, choose **Properties**, open the **Digital Signatures** tab, and check that the signer is **LEANCODE, INC.**
3. Double-click the file. Approve the Windows administrator prompt. If Windows says "Windows protected your PC", click
   **More info**, check that the publisher is LEANCODE, INC., then click **Run anyway**.
4. When it finishes, open **Start** and choose **plugable-chat**.

To update, run the newer installer; it replaces the old version. To remove the app, open
**Settings > Apps > Installed apps**, find **plugable-chat**, and choose **Uninstall**.

## 2. The first start takes a few minutes

**Tested** (timing).

The first time the app starts, it prepares your graphics card and loads the AI model. On a clean test machine the app was ready
about 2.5 minutes after the first start; on some computers it takes longer, up to about 6 minutes. Downloads of about 1.5 GB
(graphics components) and 2.5 to 4 GB (the model) are part of that, and their time depends on your internet speed.

- A progress bar appears at the bottom of the window. Leave the app open until the **Model** box at the top shows a model name with a
  check mark and the chat box says **Ask anything**.
- Later starts are much faster because everything is already on your computer.
- If a message offers **Use the CPU version (slower)**, you can choose it to run without the graphics card. **Not yet tested.**
- A **Cancel** button appears next to the graphics-component download. **Not yet tested.**

## 3. Choose a model

**Tested** for the two models listed. The app starts with **qwen3.5-4b**, which answered all seven of the demo questions below
correctly. **Phi-4-mini** is a lighter alternative that answered six of the seven correctly (the seventh was not checked).

- The **Model** box at the top of the window shows the model in use. The green **Tools** label means this model can use tools, which
  it needs in order to look things up in a database.
- To see all models, click **Settings** (bottom of the left panel), then the **Models** tab. Each model shows its size and a status:
  **Not Downloaded**, **Downloaded**, or **Loaded**. Use **Download** to fetch one and **Remove from Cache** to free the space.
  **Not yet tested.**
- A model marked **May not run here** will not work with your graphics card.

## 4. Ask a question

1. Click the box that says **Ask anything**, type your question, and send it with the round button at the lower right.
2. Your answer appears as it is written. Click **New Chat** (top of the left panel) to start a different conversation.
3. Earlier conversations are listed in the left panel. Click one to reopen it. **Not yet tested:** renaming, pinning and
   deleting conversations from the **...** menu next to each one, and searching them.

## 4a. Connect a source

**Preview features under test.** You can draft a question during setup. Wait for the model to be ready before sending it.

- Choose **Analyze a file** to browse your computer. Use **+** to attach more documents or a folder.
- Choose **Sources → Open SQLite file** for a local database. Check the database name and available tables. **Test and connect database** makes the whole file available for queries. If the database component is missing, the app offers to install it first.
- Choose **Sources → Connect a database** to configure other databases. Use a read-only database account. The app limits the SQL it accepts, and your database controls what it can actually read.
- Choose **Sources → Server URL** for a remote MCP server. Enter its name and HTTPS address. Choose **Review connection** and confirm that the address belongs to the service you want.
  - For a public server, select **Test connection**.
  - For a server that issues bearer tokens, paste your token in **Access token** and select **Test connection**. Leave out the word Bearer.
  - For a compatible browser login, select **Find browser sign-in**. Check the provider address, enter the public desktop client ID provided by your administrator and choose **Sign in with browser**. Never enter a client secret. Return to the app and review the tools within five minutes.
  - Choose **Save and connect** only if you recognize the tools. The app stores the token in macOS Keychain or Windows Credential Manager. For expired tokens, choose **Sign in again or replace token**. Linux preview does not support storing tokens. Browser sign-in and Windows credential storage still need installed-app verification.
- Choose **Local program** to run a trusted MCP program or **Import JSON** to review a single server definition. Leave passwords and tokens out of the form. **Review connection** previews a command. **Test connection** runs it on your computer, which can install software or change files even before you save.
- Review the available tools. Choose **Save and connect**. Use **Manage tools** to change or disable a connection.

Use **+ → Attach Database** or **+ → Attach Tool** to select a table or tool. Check the tool result before relying on an answer. A remote tool can receive your question and data included in the request.

## 4b. Ask a tool directly

**Not yet tested on an installed release.** Tools that accept one text input appear in **Tools** beside the model selector. A direct message goes to the selected service without local model processing. It can work while your model downloads. Each message is independent.

To switch back, choose **Use local model** in **Tools**. The app remembers the last destination. If a tool times out, check whether it already performed the action before choosing **Retry**.

## 4c. Return to a conversation

**Preview features under test.** Search by title or preview in **Search chats**. In an open chat choose **Archive chat** to hide it from the main list. Open **Archived** and choose **Unarchive chat** to restore it. **Delete** moves a chat to **Trash**. Choose **Undo** or open **Trash** and select **Restore**. Trashed chats remain on this device until you choose **Delete forever** and confirm. Permanent deletion cannot be undone.

**Edit in new chat**, **Regenerate** and **Branch here** prepare a new conversation. Review the draft and destination before pressing Send. The original stays in history. Use the **Original** and **Branch** links to switch conversations. **Export Markdown** saves the visible conversation. For a query result, select a column heading to sort and choose **Export CSV** to save the displayed rows.

**Temporary chat** excludes the conversation from saved chat history and search. It does not erase files, connected services' records, operating system logs or exported copies. Ordinary unsent text and selected file paths are stored locally. Drop a spreadsheet or document on the chat and choose **Review and attach files** to read it. When you reopen a draft, review the paths before attaching them again. **Dismiss** clears the pending selection.

**Settings → Advanced** controls the theme and developer mode. Developer mode exposes prompts and reasoning that can contain private information.

## 5. Ask questions about the demo database

Plugable Chat includes a sample database of Chicago crime reports (about 227,000 rows) so you can see how it answers
questions from data.

1. Click **Try sample data** in a new chat. Click **Add Chicago sample** if the sample is absent.
2. Turn on **Enable Database Toolbox**.
3. If a yellow notice says the toolbox is missing, click **Download toolbox** (about 216 MB). The app checks the file against a
   known checksum. (The download button was not checked on a real machine; the demo database itself, with the toolbox in place,
   was.)
4. In the **Built-in Demo Database** box, turn the source on, then click **Refresh** so the app learns the table's columns.
5. Close Settings, click **New Chat**, and ask:

| Question | The app should answer |
|---|---|
| How many crimes are in the chicago_crimes table? | 227,299 |
| What are the top 3 primary types of crime by number of incidents? | THEFT 52,813; BATTERY 41,130; CRIMINAL DAMAGE 25,135 |
| How many crimes resulted in an arrest? | 36,070 |
| Which community area has the most crimes, and how many? | Austin, 11,358 |
| How many homicides were there? | 407 |
| How many crimes involved a gun? | 18,608 |
| Which month had the most crimes? | July, 22,561 |

Each answer first shows a line such as **1 tool call**. Click it to see the database lookup and its result table, which is
where the numbers come from.

![The app answering how many crimes are in the table](images/chat-total-crimes.png)

![The app listing the top three crime types](images/chat-top-types.png)

![The app finding the busiest month](images/chat-busiest-month.png)

## 6. If something goes wrong

- **"Requested model ... is not downloaded ... using the normal startup model instead."** The model you asked for is not on your
  computer yet. The app switched to the one it has. Download the other one in **Settings > Models** if you want it.
- **The first start seems stuck.** Wait; the first start can take several minutes and shows progress at the bottom of the window.
- **The answer has a wrong number.** Click **1 tool call** to check the database result, and ask the question again. Small
  models can misread results.
- **Answers begin with the model's own reasoning** (for example, "The user asked ...") or end with a long list of follow-up ideas.
  This is how qwen3.5-4b currently writes; it does not change the numbers.

## 7. What is not supported or not yet tested

- Older NVIDIA cards (Tesla T4, RTX 20-series and earlier) are not supported.
- Linux preview packages and the macOS disk image are built and signed in CI but have not been run on a real machine. Until Apple notarization is set up, macOS asks you to confirm the first open (right-click, *Open*).
- Consumer RTX cards have not been tested; the checks above ran on an NVIDIA A10G.
