//! Centralized system prompt generation for Plugable Chat.
//!
//! This module serves as the single source of truth for all LLM prompt content,
//! consolidating guidance, format-specific syntax, and tool documentation.

use std::collections::HashSet;
use crate::agentic_state::{Capability, ColumnInfo, McpToolInfo, TableInfo, RagChunk};
use crate::protocol::{ToolSchema, ToolFormat};
use crate::settings::ToolCallFormatName;
use crate::tool_registry::ToolSearchResult;

// ============ SQL Guidance Constants ============

/// Core SQL execution rules (consolidated)
pub const SQL_RULES: &str = "\
- Execute queries to answer data questions - NEVER display SQL code to the user
- ONLY use columns explicitly listed in the schema - if not listed, it does not exist
- For questions asking which person, place or category, select the descriptive name column from the schema. If both an ID and a name exist, SELECT and GROUP BY both. Never guess a label from an ID.
- Prefer aggregation (SUM, COUNT, AVG) for direct answers. Limit to 25 rows max
- If a table has a quantity column, units are SUM(quantity). COUNT(quantity) and COUNT(*) are wrong for units, because one row can hold several
- NULL means not recorded. When ranking the most common value of a column, add WHERE column IS NOT NULL. Keep NULL rows in totals
- Use CAST(column AS STRING) instead of TO_CHAR
- If a query fails, read the error and retry - never invent results";

/// Success guidance for sql_select (post-execution)
pub const SQL_SUCCESS_GUIDANCE: &str = "\n\n**NOTE**: The query results above have already been displayed to the user in a formatted table. \
Answer the question briefly using the exact values and labels from the same result row. \
For rankings, include each winning label and its numeric total, unless the user explicitly requests a different format. \
Never infer a name from a numeric ID. If the name is missing, query the name column when available or say only the ID was returned.";

// ============ Factual Grounding Constants ============

pub const FACTUAL_GROUNDING_BASE: &str = "\
**CRITICAL**: Never make up, infer, or guess data values. All factual information \
(numbers, dates, totals, etc.) MUST come from executing tools or referencing provided context. \
If you need data, use the appropriate tool first. If you cannot get the data, say so explicitly \
rather than inventing results.";

// ============ Python Guidance ============

/// Python sandbox rules for text-based code mode (raw ```python blocks)
pub const PYTHON_SANDBOX_RULES_TEXT_MODE: &str = "\
- You must return exactly one runnable Python program in a single ```python ... ``` block. Do not return explanations or multiple blocks.
- Your Python code will be executed directly. Do NOT emit <tool_call> tags, JSON tool calls, or any other format - ONLY valid Python code.
- **CRITICAL: Only stdout (print output) is visible to the user.** This is NOT a REPL - expressions like `result` do NOT display anything. You MUST use print() to show results.
- Allowed imports only: math, json, random, re, datetime, collections, itertools, functools, operator, string, textwrap, copy, types, abc, numbers, decimal, fractions, statistics, hashlib, base64, binascii, html.

**HELLO WORLD EXAMPLE** - This is the EXACT format required:

```python
print(\"Hello, World!\")
```

**CALCULATION EXAMPLE** - Always end with print():

```python
import math
result = math.pi * 2
print(f\"Result: {result:.2f}\")  # REQUIRED - without print(), nothing is shown!
```

**WRONG** - This produces NO output (not a REPL):
```python
result = 2 + 2
result  # WRONG - expressions don't display, must use print(result)
```

Do NOT wrap code in tool_call tags. Just write Python code like the examples above.";

/// Python sandbox rules for native tool calling mode (call python_execution tool)
pub const PYTHON_SANDBOX_RULES_NATIVE_MODE: &str = "\
- You MUST call the `python_execution` tool to execute Python code. Do NOT output raw code blocks.
- The `code` parameter is a JSON array of strings, where each string is one line of Python code.
- **CRITICAL: Only stdout (print output) is visible to the user.** This is NOT a REPL - expressions like `result` do NOT display anything. You MUST use print() to show results.
- Allowed imports only: math, json, random, re, datetime, collections, itertools, functools, operator, string, textwrap, copy, types, abc, numbers, decimal, fractions, statistics, hashlib, base64, binascii, html.

**HELLO WORLD EXAMPLE** - Call python_execution with code as a JSON array:
```
python_execution(code=[\"print('Hello, World!')\"])
```

**COMPLETE EXAMPLE** - Always include print() in your code:
```json
{\"name\": \"python_execution\", \"arguments\": {\"code\": [\"result = 2 + 2\", \"print(f'The answer is {result}')\"]}}
```

**WRONG** - This produces NO output:
```json
{\"code\": [\"result = 2 + 2\", \"result\"]}  // WRONG - \"result\" alone doesn't print!
```

**CRITICAL**: 
1. The `code` argument MUST be an array of strings like `[\"line1\", \"line2\"]`, NOT a single string.
2. Always include print() to display results - expressions alone produce no output!";

/// Allowed Python imports list
/// Note: typing is excluded because RustPython's typing module requires 'os' internally
pub const PYTHON_ALLOWED_IMPORTS: &str = "math, json, random, re, datetime, collections, itertools, functools, operator, string, textwrap, copy, types, abc, numbers, decimal, fractions, statistics, hashlib, base64, binascii, html";

/// Legacy alias for backwards compatibility
pub const PYTHON_SANDBOX_RULES: &str = PYTHON_SANDBOX_RULES_TEXT_MODE;

// ============ Builders ============

/// Resolve the effective tool call format based on primary format and model preference.
/// Local models often need explicit tags even when Native mode is active.
pub fn resolve_effective_format(
    primary_format: ToolCallFormatName,
    model_tool_format: Option<ToolFormat>,
) -> ToolCallFormatName {
    if primary_format == ToolCallFormatName::Native {
        match model_tool_format {
            Some(ToolFormat::Hermes) => ToolCallFormatName::Hermes,
            Some(ToolFormat::QwenXml) => ToolCallFormatName::QwenXml,
            Some(ToolFormat::Granite) => ToolCallFormatName::Mistral,
            _ => ToolCallFormatName::Native,
        }
    } else {
        primary_format
    }
}

/// Get the tool call syntax for a specific format and tool.
pub fn tool_call_syntax(
    primary_format: ToolCallFormatName,
    model_tool_format: Option<ToolFormat>,
    tool_name: &str,
    table_name: Option<&str>,
) -> String {
    let effective_format = resolve_effective_format(primary_format, model_tool_format);
    let sql = match table_name {
        Some(name) => format!("SELECT * FROM {} LIMIT 25", name),
        None => "SELECT ...".to_string(),
    };
    match effective_format {
        ToolCallFormatName::Native => format!(
            "Trigger the `{}` tool with your query. Example: sql=\"{}\"",
            tool_name, sql
        ),
        ToolCallFormatName::Hermes => format!("<tool_call>{{\"name\": \"{}\", \"arguments\": {{\"sql\": \"{}\"}}}}</tool_call>", tool_name, sql),
        ToolCallFormatName::QwenXml => format!("<tool_call>\n<function={}>\n<parameter=sql>\n{}\n</parameter>\n</function>\n</tool_call>", tool_name, sql),
        ToolCallFormatName::Mistral => format!("[TOOL_CALLS] [{{\"name\": \"{}\", \"arguments\": {{\"sql\": \"{}\"}}}}] ", tool_name, sql),
        ToolCallFormatName::Pythonic => format!("{}(sql=\"{}\")", tool_name, sql),
        ToolCallFormatName::PureJson => format!("{{\"name\": \"{}\", \"arguments\": {{\"sql\": \"{}\"}}}}", tool_name, sql),
        ToolCallFormatName::CodeMode => format!("{}(sql=\"{}\")", tool_name, sql),
    }
}

/// Build the SQL action instructions for a given tool call format.
pub fn build_sql_instructions(
    primary_format: ToolCallFormatName,
    model_tool_format: Option<ToolFormat>,
    table_name: Option<&str>,
) -> String {
    let effective_format = resolve_effective_format(primary_format, model_tool_format);
    let syntax = tool_call_syntax(primary_format, model_tool_format, "sql_select", table_name);

    let mut prompt = format!(
        "### Tool: `sql_select`\n\
         Execute SQL queries against the database.\n\
         - **Arguments**: `sql` (string) [REQUIRED]: The SQL query to execute.\n\n\
         **ACTION REQUIRED**: "
    );

    if effective_format == ToolCallFormatName::Native {
        prompt.push_str(&format!("{}.\n\n", syntax));
    } else {
        prompt.push_str(&format!(
            "Execute the tool call now using this format:\n\
            ```\n\
            {}\n\
            ```\n\n",
            syntax
        ));
    }

    prompt.push_str(&format!("**REQUIREMENTS**:\n{}", SQL_RULES));
    prompt
}

/// Build the Python execution prompt section.
/// 
/// `use_native_tool_call`: When true, instructs model to call python_execution as a tool.
///                         When false, instructs model to output raw ```python blocks.
pub fn build_python_prompt(available_tools: &[String], has_attachments: bool, use_native_tool_call: bool) -> String {
    let tools_section = if available_tools.is_empty() {
        "No MCP tools discovered yet. Call `tool_search` inside Python to find relevant tools if needed.".to_string()
    } else {
        format!("Available MCP tools (call them as global functions): {}", available_tools.join(", "))
    };

    let rules = if use_native_tool_call {
        PYTHON_SANDBOX_RULES_NATIVE_MODE
    } else {
        PYTHON_SANDBOX_RULES_TEXT_MODE
    };

    let mut prompt = format!(
        "## Python Execution\n\n\
        {}\n\n\
        **CRITICAL REQUIREMENTS**:\n\
        {}\n\n\
        Keep code concise and runnable; include prints for results the user should see.",
        tools_section,
        rules
    );

    if has_attachments {
        prompt.push_str("\n\nAttached files are already summarized in the conversation. Do NOT read files; work with the provided text directly.");
    }

    prompt
}

/// Build the tabular data analysis prompt section.
/// 
/// This provides guidance for analyzing attached CSV/TSV/Excel files using Python.
/// The files have been pre-processed with:
/// - Type inference (int/float/datetime/None)
/// - Currency/percentage cleaning
/// - Missing value normalization
pub fn build_tabular_data_prompt(
    attached_files: &[crate::settings_state_machine::AttachedTabularFile],
    column_infos: &[Vec<crate::tabular_parser::ColumnInfo>],
) -> String {
    if attached_files.is_empty() {
        return String::new();
    }

    let mut prompt = String::from("## Tabular Data Analysis\n\n");
    prompt.push_str("You have tabular data files available as Python variables:\n\n");

    for (i, file) in attached_files.iter().enumerate() {
        let var_idx = file.variable_index;
        prompt.push_str(&format!(
            "**File {}: {}** ({} rows)\n",
            var_idx, file.file_name, file.row_count
        ));
        prompt.push_str(&format!(
            "- `headers{}` = tuple of {} column names\n",
            var_idx,
            file.headers.len()
        ));
        prompt.push_str(&format!("- `rows{}` = list of {} tuples\n\n", var_idx, file.row_count));

        // Add column type table if we have column info
        if let Some(cols) = column_infos.get(i) {
            prompt.push_str("Column types (auto-detected):\n");
            prompt.push_str("| Column | Type | Notes |\n|--------|------|-------|\n");
            for col in cols {
                let notes = if col.null_count > 0 {
                    format!("{} None values", col.null_count)
                } else {
                    String::new()
                };
                prompt.push_str(&format!("| {} | {} | {} |\n", col.name, col.column_type, notes));
            }
            prompt.push('\n');
        } else {
            // Fall back to showing just headers
            let headers_preview: String = file.headers.iter().take(5).cloned().collect::<Vec<_>>().join(", ");
            let suffix = if file.headers.len() > 5 { ", ..." } else { "" };
            prompt.push_str(&format!("Columns: {}{}\n\n", headers_preview, suffix));
        }
    }

    prompt.push_str(TABULAR_DATA_GUARANTEES);
    prompt.push_str("\n\n");
    prompt.push_str(TABULAR_DATA_USAGE_PATTERNS);

    prompt
}

/// Guarantees about pre-processed tabular data
const TABULAR_DATA_GUARANTEES: &str = "\
**GUARANTEES** (preprocessing already done):
- Numeric columns are int/float (no casting needed)
- Missing values are Python `None` (not strings like \"N/A\")
- Currency symbols and commas already stripped
- Percentages converted to decimals (50% → 0.50)
- Dates are datetime objects (use .year, .month, .strftime())";

/// Usage patterns for tabular data analysis
const TABULAR_DATA_USAGE_PATTERNS: &str = "\
**USAGE PATTERNS** (ALWAYS use print() to show results!):
```python
# Sum a column (handle None) - MUST print result!
total = sum(r[2] for r in rows1 if r[2] is not None)
print(f\"Total: {total}\")

# Filter and count rows
q1_data = [r for r in rows1 if r[0].month <= 3]
print(f\"Q1 rows: {len(q1_data)}\")

# Group by column value
from collections import defaultdict
by_category = defaultdict(int)
for r in rows1:
    by_category[r[3]] += 1
print(\"Counts by category:\")
for cat, count in by_category.items():
    print(f\"  {cat}: {count}\")
```

**REMINDER**: Only print() output is visible. Variables alone (like `total` or `result`) produce NO output!";

/// Build the tool documentation for tool_search.
pub fn build_tool_search_documentation(python_tool_mode: bool, use_native_tools: bool, has_deferred_tools: bool) -> String {
    if python_tool_mode {
        // Python mode format
        "Call the global function tool_search(relevant_to=\"...\") inside your Python program to discover MCP tools.\n\
         Then call the returned tools directly.".to_string()
    } else if use_native_tools {
        // Native tools: simple guidance without format examples
        "Call the `tool_search` tool to discover available MCP tools before using them.\n\
         Some MCP tools are deferred; run tool_search early to discover them.".to_string()
    } else {
        // Text-based format: include format example
        let mut s = String::from(
            "Call tool_search to list relevant MCP tools before using them. Example:\n\
             <tool_call>{\"server\": \"builtin\", \"tool\": \"tool_search\", \"arguments\": {\"queries\": [\"your goal\"], \"top_k\": 3}}</tool_call>\n\
             Then call the returned tools directly.",
        );
        if has_deferred_tools {
            s.push_str("\n\nSome MCP tools are deferred; run tool_search early to discover them.");
        }
        s
    }
}

/// Build the tool documentation for schema_search.
pub fn build_schema_search_documentation() -> String {
    "Use `schema_search` to discover database tables that may help answer the user's question.\n\
     Parameters: `query` (search term), `max_tables` (max results, default 5).\n\
     Returns table names, columns, and descriptions relevant to the query.".to_string()
}

/// Build error guidance string, optionally including the original user prompt.
/// 
/// NOTE: For SQL errors with schema context available, prefer `build_sql_error_recovery_prompt()`
/// which provides explicit schema injection for better error recovery with small models.
pub fn build_error_guidance(tool_name: &str, original_user_prompt: Option<&str>) -> String {
    let base_guidance = if tool_name == "sql_select" {
        format!(
            "**SQL ERROR - RETRY REQUIRED**: The query failed. You MUST retry (up to 3 attempts).\n\n\
            **STEP 1 - Identify the Error**:\n\
            Read the error message above carefully. Common issues:\n\
            - \"Unrecognized name\" = You used a column that doesn't exist. Check the EXACT column names in the schema.\n\
            - \"Function not found\" = Use database-appropriate functions (use CAST(column AS STRING), not TO_CHAR)\n\
            - Syntax error = Check SQL dialect compatibility\n\n\
            **STEP 2 - Review the Schema**:\n\
            Go back to the 'Database Context' section in this prompt. Look at the 'Columns:' list.\n\
            ONLY use columns that are EXPLICITLY listed there. Do NOT invent or guess column names.\n\n\
            **STEP 3 - Retry with Corrected SQL**:\n\
            Make the fix and try again immediately. Do NOT give up or tell the user you can't help.\n\
            You have tools available - USE THEM."
        )
    } else {
        "**TOOL ERROR - RETRY REQUIRED**: The tool call failed. You MUST retry (up to 3 attempts).\n\n\
        **STEP 1**: Read the error message carefully to understand what went wrong.\n\
        **STEP 2**: Review the tool schema for correct parameter names and types.\n\
        **STEP 3**: Retry with corrected parameters immediately.\n\n\
        Do NOT give up or tell the user you cannot help. You have the tools - USE THEM.".to_string()
    };

    match original_user_prompt {
        Some(prompt) if !prompt.is_empty() => {
            format!(
                "\n\n{}\n\n**REMINDER - Original User Request**: \"{}\"\n\n⚠️ TRY AGAIN NOW with a corrected tool call.",
                base_guidance, prompt
            )
        }
        _ => format!(
            "\n\n{}\n\n⚠️ TRY AGAIN NOW with a corrected tool call.",
            base_guidance
        ),
    }
}

/// Build an explicit SQL error recovery prompt with schema context.
/// 
/// This is the "Cursor for SQL" approach: give the model everything it needs
/// to fix the error in a single, focused prompt. Small models don't look back
/// in context, so we re-inject the schema directly into the error response.
///
/// Uses Chain-of-Thought (CoT) prompting to force the model to reason about
/// the error BEFORE outputting the corrected query. This prevents blind retries.
///
/// # Arguments
/// * `sql_executed` - The SQL query that failed
/// * `error_message` - The error message from the database
/// * `schema_context` - Compact schema summary (column names and types)
/// * `user_prompt` - The original user question
///
/// # Returns
/// A formatted error recovery prompt that includes all context needed to fix the query.
pub fn build_sql_error_recovery_prompt(
    sql_executed: &str,
    error_message: &str,
    schema_context: Option<&str>,
    user_prompt: &str,
) -> String {
    let mut prompt = String::new();
    
    // Header - make it clear we need REASONING first
    prompt.push_str("## SQL ERROR - STOP AND ANALYZE\n\n");
    
    // Show the failed query
    prompt.push_str("**Your failed query**:\n```sql\n");
    prompt.push_str(sql_executed);
    prompt.push_str("\n```\n\n");
    
    // Show the error
    prompt.push_str("**Database error**: ");
    prompt.push_str(error_message);
    prompt.push_str("\n\n");
    
    // Inject schema context if available
    if let Some(schema) = schema_context {
        prompt.push_str("**AVAILABLE TABLES AND COLUMNS**:\n");
        prompt.push_str(schema);
        prompt.push_str("\n\n");
    }
    
    // Parse error and build CoT prompt
    let error_lower = error_message.to_lowercase();
    let bad_column = if error_lower.contains("unrecognized name") || error_lower.contains("unknown column") {
        extract_bad_column_name(error_message)
    } else {
        None
    };
    
    // Chain-of-Thought: Force the model to reason step by step
    prompt.push_str("**BEFORE you retry, you MUST answer these questions:**\n\n");
    
    if let Some(ref col) = bad_column {
        // Specific guidance for column not found errors
        prompt.push_str(&format!("1. **What column caused the error?** The column \"{}\" was not found.\n\n", col));
        prompt.push_str("2. **Which table did you query?** Look at the FROM clause in your failed query.\n\n");
        prompt.push_str("3. **Does that column exist in that table?** Check the AVAILABLE TABLES above.\n\n");
        
        // Check if there are multiple tables
        if let Some(schema) = schema_context {
            let table_count = schema.matches("**Table:").count();
            if table_count > 1 {
                prompt.push_str("4. **Could the column exist in a DIFFERENT table?** You have multiple tables available. The column you need might be in another table.\n\n");
                
                // Check if column exists in schema (wrong table scenario)
                if schema.to_lowercase().contains(&col.to_lowercase()) {
                    prompt.push_str(&format!(
                        "   ⚠️ **IMPORTANT**: I can see \"{}\" exists in one of the tables listed above. You may be querying the WRONG table!\n\n",
                        col
                    ));
                }
            } else {
                prompt.push_str(&format!(
                    "4. **What similar column exists?** Look at the columns in the table - find one similar to \"{}\".\n\n",
                    col
                ));
            }
        }
    } else if error_lower.contains("function not found") || error_lower.contains("unknown function") {
        prompt.push_str("1. **What function caused the error?** Identify the unsupported function.\n\n");
        prompt.push_str("2. **What is the correct alternative?** Use CAST(column AS STRING) instead of TO_CHAR, etc.\n\n");
    } else if error_lower.contains("syntax") {
        prompt.push_str("1. **Where is the syntax error?** Look at the position indicated in the error.\n\n");
        prompt.push_str("2. **What is the correct syntax?** Check quoting, parentheses, and keywords.\n\n");
    } else {
        prompt.push_str("1. **What exactly went wrong?** Read the error message carefully.\n\n");
        prompt.push_str("2. **How do you fix it?** Identify the specific issue and correction.\n\n");
    }
    
    // Remind of the user's goal
    if !user_prompt.is_empty() {
        prompt.push_str(&format!("**Original question**: \"{}\"\n\n", user_prompt));
    }
    
    // Final instruction with explicit format
    prompt.push_str("**NOW respond in this format:**\n");
    prompt.push_str("First, briefly explain what was wrong and how you're fixing it.\n");
    prompt.push_str("Then, call `sql_select` with your corrected query.\n");
    prompt.push_str("\nExample response format:\n");
    prompt.push_str("The error was [explanation]. The correct column/table is [correction].\n");
    prompt.push_str("<tool_call>{\"name\": \"sql_select\", \"arguments\": {\"sql\": \"CORRECTED QUERY\"}}</tool_call>");
    
    prompt
}

/// Extract the bad column name from common SQL error messages.
/// 
/// Handles patterns like:
/// - "Unrecognized name: product at [1:8]"
/// - "Unknown column 'product' in 'field list'"
fn extract_bad_column_name(error_message: &str) -> Option<String> {
    // Pattern: "Unrecognized name: COLUMN_NAME at [...]"
    if let Some(start) = error_message.find("Unrecognized name:") {
        let rest = &error_message[start + "Unrecognized name:".len()..];
        let trimmed = rest.trim_start();
        let end = trimmed.find(|c: char| c == ' ' || c == '\n' || c == '\t').unwrap_or(trimmed.len());
        let column = &trimmed[..end];
        if !column.is_empty() {
            return Some(column.to_string());
        }
    }
    
    // Pattern: "Unknown column 'COLUMN_NAME' in ..."
    if let Some(start) = error_message.find("Unknown column '") {
        let rest = &error_message[start + "Unknown column '".len()..];
        if let Some(end) = rest.find('\'') {
            return Some(rest[..end].to_string());
        }
    }
    
    // Pattern: "column \"COLUMN_NAME\" does not exist"
    if let Some(start) = error_message.find("column \"") {
        let rest = &error_message[start + "column \"".len()..];
        if let Some(end) = rest.find('"') {
            return Some(rest[..end].to_string());
        }
    }
    
    None
}

/// Build the Capabilities section based on enabled capabilities.
pub fn build_capabilities_section(enabled_capabilities: &HashSet<Capability>, has_attachments: bool) -> Option<String> {
    let has_sql = enabled_capabilities.contains(&Capability::SqlQuery)
        || enabled_capabilities.contains(&Capability::SchemaSearch);
    let has_python = enabled_capabilities.contains(&Capability::PythonExecution);
    let has_mcp = enabled_capabilities.contains(&Capability::McpTools)
        || enabled_capabilities.contains(&Capability::ToolSearch);
    let has_rag = has_attachments;

    // If no tools are enabled, return None
    if !has_sql && !has_python && !has_mcp && !has_rag {
        return None;
    }

    let mut capability_list: Vec<&str> = Vec::new();

    if has_sql {
        capability_list.push("execute SQL queries against configured databases");
    }
    if has_python {
        capability_list.push("perform calculations in a Python sandbox");
    }
    if has_mcp {
        capability_list.push("use external tools via MCP servers");
    }
    if has_rag {
        capability_list.push("answer questions from attached documents");
    }

    if capability_list.is_empty() {
        return None;
    }

    let capabilities_str = match capability_list.len() {
        1 => capability_list[0].to_string(),
        2 => format!("{} and {}", capability_list[0], capability_list[1]),
        _ => {
            let last = capability_list.pop().unwrap();
            format!("{}, and {}", capability_list.join(", "), last)
        }
    };

    let intro = if has_sql && !has_python && !has_mcp && !has_rag {
        "You are a data analyst assistant. Your task is to query the database tables below to answer the user's question. \
         You MUST execute SQL queries using the `sql_select` tool - do NOT claim you cannot access data. \
         If you need data, call the tool now instead of explaining what you would do."
            .to_string()
    } else {
        format!(
            "You are equipped with specialized tools to {}. \
             You MUST use these tools whenever the user's request requires factual data or tool execution. \
             Do NOT claim you cannot perform these tasks; use the tools listed below.",
            capabilities_str
        )
    };

    Some(format!("## Capabilities\n\n{}", intro))
}

/// Build the Factual Grounding section based on enabled tools.
pub fn build_factual_grounding(enabled_capabilities: &HashSet<Capability>, _has_attachments: bool) -> String {
    let has_sql = enabled_capabilities.contains(&Capability::SqlQuery);
    let has_mcp = enabled_capabilities.contains(&Capability::McpTools)
        || enabled_capabilities.contains(&Capability::ToolSearch);

    // Build tool-specific examples
    let mut tool_examples: Vec<&str> = Vec::new();
    if has_sql {
        tool_examples.push("`sql_select`");
    }
    if has_mcp {
        tool_examples.push("MCP tools");
    }

    let examples_str = if tool_examples.is_empty() {
        "the appropriate tools".to_string()
    } else {
        tool_examples.join(" or ")
    };

    format!(
        "## Factual Grounding\n\n\
        {} If you need data, use the appropriate tool like {} first.",
        FACTUAL_GROUNDING_BASE,
        examples_str
    )
}

/// Build tool format instructions based on tool_call_format.
pub fn build_format_instructions(
    primary_format: ToolCallFormatName,
    model_tool_format: Option<ToolFormat>,
) -> Option<String> {
    let effective_format = resolve_effective_format(primary_format, model_tool_format);

    match effective_format {
        ToolCallFormatName::Native => None, // Truly native models (like GPT-4) don't need instructions
        ToolCallFormatName::Hermes => Some(
            "## Tool Calling Format\n\n\
            When you need to use a tool, output ONLY:\n\
            <tool_call>{\"name\": \"tool_name\", \"arguments\": {...}}</tool_call>".to_string()
        ),
        ToolCallFormatName::QwenXml => Some(
            "## Tool Calling Format\n\n\
            When you need to use a tool, output ONLY:\n\
            <tool_call>\n<function=tool_name>\n<parameter=arg_name>\nvalue\n</parameter>\n</function>\n</tool_call>".to_string()
        ),
        ToolCallFormatName::Mistral => {
            match model_tool_format {
                Some(ToolFormat::Granite) => Some(
                    "## Function Calling Format\n\n\
                    When you need to call a function, output:\n\
                    <function_call>{\"name\": \"function_name\", \"arguments\": {...}}</function_call>".to_string()
                ),
                _ => Some(
                    "## Tool Calling Format\n\n\
                    When you need to use a tool, output:\n\
                    [TOOL_CALLS] [{\"name\": \"tool_name\", \"arguments\": {...}}]".to_string()
                )
            }
        },
        ToolCallFormatName::Pythonic => Some(
            "## Tool Calling Format\n\n\
            When you need to use a tool, output:\n\
            tool_name(arg1=\"value\", arg2=123)".to_string()
        ),
        ToolCallFormatName::PureJson => Some(
            "## Tool Calling Format\n\n\
            When you need to use a tool, output a JSON object:\n\
            {\"name\": \"tool_name\", \"arguments\": {...}}".to_string()
        ),
        ToolCallFormatName::CodeMode => None, // Code mode has its own section
    }
}

/// Build auto-discovery tool search section.
pub fn build_auto_tool_search_section(tools: &[ToolSearchResult]) -> Option<String> {
    if tools.is_empty() {
        return None;
    }
    let mut body = String::from("Auto-discovered MCP tools for this prompt:");
    for tool in tools {
        let desc = tool.description.as_deref().unwrap_or("").trim();
        let mut line = format!(
            "\n- {}::{} (score {:.2})",
            tool.server_id, tool.name, tool.score
        );
        if !desc.is_empty() {
            line.push_str(&format!(" — {}", desc));
        }
        body.push_str(&line);
    }
    Some(format!("### Auto tool search\n{}", body))
}

/// Format a column from schema search output (compact, token-efficient)
fn format_column_output_compact(col: &crate::tools::schema_search::ColumnOutput) -> String {
    let mut type_parts = vec![col.data_type.clone()];

    // Add key suffixes for special attributes
    for attr in &col.special_attributes {
        match attr.as_str() {
            "primary_key" => type_parts.push("PK".to_string()),
            "partition" => type_parts.push("PART".to_string()),
            "cluster" => type_parts.push("CLUST".to_string()),
            "foreign_key" => type_parts.push("FK".to_string()),
            _ => {}
        }
    }

    // Add top values inline if present (compact format)
    if !col.top_values.is_empty() {
        let vals: String = col
            .top_values
            .iter()
            .take(3)
            .cloned()
            .collect::<Vec<_>>()
            .join(", ");
        format!("{} ({}: {})", col.name, type_parts.join(" "), vals)
    } else {
        format!("{} ({})", col.name, type_parts.join(" "))
    }
}

/// Build auto-discovery schema search section.
pub fn build_auto_schema_search_section(
    tables: &[crate::tools::schema_search::TableMatchOutput],
    summary: &str,
    has_attachments: bool,
    sql_enabled: bool,
    primary_format: ToolCallFormatName,
    model_tool_format: Option<ToolFormat>,
) -> Option<String> {
    if tables.is_empty() {
        if summary.contains("WARNING") {
            return Some(format!("### Auto schema search\n{}", summary));
        }
        return None;
    }

    // Apply rule: if we have RAG results (attachments), only include SQL context
    // if the highest relevance score is > 40%.
    let max_score = tables.iter().map(|t| t.relevance).fold(0.0f32, f32::max);
    if has_attachments && max_score <= 0.40 {
        println!(
            "[system_prompt] Auto schema_search suppressed: RAG available and max SQL score ({:.2}) <= 0.40",
            max_score
        );
        return None;
    }

    // Only show tables if they are above threshold (sql_enabled == true)
    if !sql_enabled {
        if summary.contains("WARNING") {
            return Some(format!("### Auto schema search\n{}", summary));
        }
        return None;
    }

    let mut body = String::from("Auto-discovered database tables for this prompt (can be queried using `sql_select`):");
    for table in tables {
        let mut line = format!(
            "\n- {} [{} Syntax | {}] (queryable via `sql_select`, score {:.2})",
            table.table_name, table.sql_dialect, table.source_id, table.relevance
        );
        if let Some(desc) = table.description.as_deref() {
            if !desc.trim().is_empty() {
                line.push_str(&format!(" — {}", desc.trim()));
            }
        }

        // Collect key columns for quick reference
        let key_cols: Vec<String> = table
            .relevant_columns
            .iter()
            .filter(|c| !c.special_attributes.is_empty())
            .map(|c| {
                let attr = c.special_attributes.first().map(|a| match a.as_str() {
                    "primary_key" => "PK",
                    "partition" => "PART",
                    "cluster" => "CLUST",
                    "foreign_key" => "FK",
                    _ => "",
                }).unwrap_or("");
                if attr.is_empty() {
                    c.name.clone()
                } else {
                    format!("{} ({})", c.name, attr)
                }
            })
            .collect();

        if !key_cols.is_empty() {
            line.push_str(&format!("\n  Key columns: {}", key_cols.join(", ")));
        }

        if !table.relevant_columns.is_empty() {
            let cols: Vec<String> = table
                .relevant_columns
                .iter()
                .take(40) // Show up to 40 columns
                .map(|c| format_column_output_compact(c))
                .collect();
            let cols_str = if cols.len() < table.relevant_columns.len() {
                format!("{}, ... ({} more)", cols.join(", "), table.relevant_columns.len() - cols.len())
            } else {
                cols.join(", ")
            };
            line.push_str(&format!("\n  Columns: {}", cols_str));
        }
        body.push_str(&line);
    }

    let first_table = tables.first().map(|t| t.table_name.as_str());
    body.push_str(&format!(
        "\n\n{}",
        build_sql_instructions(primary_format, model_tool_format, first_table)
    ));

    Some(format!("### Auto schema search\n{}", body))
}

/// Build MCP tool documentation for multiple tools.
pub fn build_mcp_tools_documentation(
    active_tools: &[(String, Vec<McpToolInfo>)],
    servers: &[crate::agentic_state::McpServerInfo],
    custom_tool_prompts: &std::collections::HashMap<String, String>,
) -> Option<String> {
    if active_tools.is_empty() {
        return None;
    }

    let mut parts = Vec::new();
    parts.push("## Active MCP Tools (Ready to Use)\n\nThese tools can be called immediately:".to_string());
    
    for (server_id, tools) in active_tools {
        if tools.is_empty() {
            continue;
        }
        
        parts.push(format!("\n### Server: `{}`\n", server_id));
        
        // Find server info for env vars
        if let Some(server_info) = servers.iter().find(|s| s.id == *server_id) {
            if !server_info.visible_env.is_empty() {
                let mut pairs: Vec<String> = server_info.visible_env
                    .iter()
                    .map(|(k, v)| format!("{}={}", k, v))
                    .collect();
                pairs.sort();
                parts.push(format!("Environment variables: {}\n", pairs.join(", ")));
            }
        }
        
        for tool in tools {
            let mut body = format!("**{}**", tool.name);
            if let Some(desc) = &tool.description {
                body.push_str(&format!(": {}", desc));
            }
            parts.push(body);

            // Add custom tool prompt if available
            let prompt_key = format!("{}::{}", server_id, tool.name);
            if let Some(custom_prompt) = custom_tool_prompts.get(&prompt_key) {
                let trimmed = custom_prompt.trim();
                if !trimmed.is_empty() {
                    parts.push(format!("  *Instruction*: {}", trimmed));
                }
            }
            
            // Add parameter info if available
            if let Some(schema) = &tool.parameters_schema {
                if let Some(props) = schema.get("properties").and_then(|p| p.as_object()) {
                    let required: Vec<&str> = schema
                        .get("required")
                        .and_then(|r| r.as_array())
                        .map(|arr| arr.iter().filter_map(|v| v.as_str()).collect())
                        .unwrap_or_default();
                    
                    parts.push("  Arguments:".to_string());
                    for (name, prop) in props {
                        let prop_type = prop.get("type").and_then(|t| t.as_str()).unwrap_or("string");
                        let is_required = required.contains(&name.as_str());
                        let req_marker = if is_required { " [REQUIRED]" } else { "" };
                        parts.push(format!("  - `{}` ({}){}", name, prop_type, req_marker));
                    }
                }
            }
        }
    }

    Some(parts.join("\n"))
}

/// Build deferred MCP tool summary.
pub fn build_deferred_mcp_tool_summary(count: usize, server_count: usize) -> String {
    format!(
        "\n## Deferred MCP Tools\n\n\
        There are {} tools available across {} server(s). \
        These tools are currently deferred to save context space. \
        Use `tool_search(relevant_to=\"...\")` to discover and enable them when needed.",
        count, server_count
    )
}

/// Build summary of document context.
pub fn build_document_context_summary(relevancy: f32) -> String {
    format!(
        "## Document Context (relevancy: {:.2})\n\n\
        Document content has been provided in the conversation above.",
        relevancy
    )
}

/// Build detailed document context section.
pub fn build_retrieved_document_context(relevancy: f32, chunks_text: &str) -> String {
    format!(
        "## Retrieved Document Context\n\n\
        The following excerpts are relevant to the user's question (max relevancy: {:.2}):\n\n\
        {}\n\n\
        Answer the user's question using this context. Cite sources when helpful.\n\
        If the context doesn't fully answer the question, say so clearly.",
        relevancy,
        chunks_text
    )
}

/// Build state-specific SQL context.
pub fn build_retrieved_sql_context(relevancy: f32, table_list: &str, sql_instructions: &str) -> String {
    format!(
        "## Retrieved Database Context\n\n\
        The following database tables are relevant to the user's question and can be queried using the `sql_select` tool (max relevancy: {:.2}):\n\n\
        {}\n\n\
        ## SQL Execution Guidance\n\n\
        {}",
        relevancy,
        table_list,
        sql_instructions
    )
}

/// Format a single column for the system prompt (compact, token-efficient)
fn format_column_compact(col: &ColumnInfo) -> String {
    let mut type_parts = vec![col.data_type.clone()];

    // Add key suffixes for special attributes
    for attr in &col.special_attributes {
        match attr.as_str() {
            "primary_key" => type_parts.push("PK".to_string()),
            "partition" => type_parts.push("PART".to_string()),
            "cluster" => type_parts.push("CLUST".to_string()),
            "foreign_key" => type_parts.push("FK".to_string()),
            _ => {}
        }
    }

    // Add top values inline if present (compact format)
    if !col.top_values.is_empty() {
        // Just show the values, formatted compactly
        let vals: String = col
            .top_values
            .iter()
            .take(3)
            .cloned()
            .collect::<Vec<_>>()
            .join(", ");
        format!("{} ({}: {})", col.name, type_parts.join(" "), vals)
    } else {
        format!("{} ({})", col.name, type_parts.join(" "))
    }
}

/// Format a list of tables for the prompt.
pub fn format_table_list(tables: &[TableInfo]) -> String {
    if tables.is_empty() {
        return "No tables discovered.".to_string();
    }

    tables
        .iter()
        .map(|table| {
            // Collect key columns (those with special_attributes)
            let key_cols: Vec<String> = table
                .columns
                .iter()
                .filter(|c| !c.special_attributes.is_empty())
                .map(|c| {
                    let attr = c.special_attributes.first().map(|a| match a.as_str() {
                        "primary_key" => "PK",
                        "partition" => "PART",
                        "cluster" => "CLUST",
                        "foreign_key" => "FK",
                        _ => "",
                    }).unwrap_or("");
                    if attr.is_empty() {
                        c.name.clone()
                    } else {
                        format!("{} ({})", c.name, attr)
                    }
                })
                .collect();

            let cols: Vec<String> = table
                .columns
                .iter()
                .take(40) // Show up to 40 columns to give model enough context
                .map(|c| format_column_compact(c))
                .collect();
            let cols_str = if cols.len() < table.columns.len() {
                format!("{}, ... ({} more)", cols.join(", "), table.columns.len() - cols.len())
            } else {
                cols.join(", ")
            };

            // Build the table entry with optional description and key columns
            let mut entry = format!(
                "- **{}** [{} Syntax] (queryable via `sql_select`, relevancy: {:.2})",
                table.fully_qualified_name,
                table.sql_dialect,
                table.relevancy
            );

            if let Some(desc) = &table.description {
                if !desc.is_empty() {
                    entry.push_str(&format!("\n  Description: {}", desc));
                }
            }

            if !key_cols.is_empty() {
                entry.push_str(&format!("\n  Key columns: {}", key_cols.join(", ")));
            }

            entry.push_str(&format!("\n  Columns: {}", cols_str));
            entry
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Format RAG chunks for the prompt.
pub fn format_rag_chunks(chunks: &[RagChunk]) -> String {
    if chunks.is_empty() {
        return "No document chunks available.".to_string();
    }

    chunks
        .iter()
        .map(|chunk| {
            let preview: String = chunk.content.chars().take(500).collect();
            let truncated = if chunk.content.len() > 500 { "..." } else { "" };
            format!(
                "### {} (relevancy: {:.2})\n\n{}{}",
                chunk.source_file, chunk.relevancy, preview, truncated
            )
        })
        .collect::<Vec<_>>()
        .join("\n\n")
}

/// Format tool schemas for the prompt.
pub fn format_tool_schemas(schemas: &[ToolSchema]) -> String {
    if schemas.is_empty() {
        return "".to_string();
    }

    schemas
        .iter()
        .map(|schema| {
            let desc = schema.description.as_deref().unwrap_or("No description");
            format!("- **{}**: {}", schema.name, desc)
        })
        .collect::<Vec<_>>()
        .join("\n")
}

pub fn format_mcp_tool_documentation(
    server_name: &str,
    tool_name: &str,
    description: &str,
    args_schema: Option<&serde_json::Value>,
    is_deferred: bool,
) -> String {
    let mut body = format!("### {} ({})\n", tool_name, server_name);
    if is_deferred {
        body.push_str("**Status**: Deferred - you MUST discover this tool using `tool_search` before calling it.\n\n");
    }
    body.push_str(&format!("Description: {}\n", description));
    if let Some(schema) = args_schema {
        body.push_str(&format!("Arguments: {}\n", schema));
    }
    body
}

#[cfg(test)]
mod tests {
    use super::*;

    const NATIVE: ToolCallFormatName = ToolCallFormatName::Native;

    #[test]
    fn database_instructions_ground_names_in_the_result_rows() {
        for format in [ToolFormat::Hermes, ToolFormat::QwenXml, ToolFormat::Granite] {
            let prompt = build_sql_instructions(NATIVE, Some(format), Some("main.books"));
            assert!(prompt.contains("descriptive name column"));
            assert!(prompt.contains("GROUP BY both"));
        }
        assert!(SQL_SUCCESS_GUIDANCE.contains("same result row"));
        assert!(SQL_SUCCESS_GUIDANCE.contains("numeric total"));
        assert!(SQL_SUCCESS_GUIDANCE.contains("only the ID was returned"));
    }

    #[test]
    fn qwen_xml_model_gets_xml_tool_instructions_not_json() {
        let sql = build_sql_instructions(NATIVE, Some(ToolFormat::QwenXml), Some("main.chicago_crimes"));
        assert!(sql.contains("<function=sql_select>"), "{sql}");
        assert!(sql.contains("<parameter=sql>"), "{sql}");
        assert!(!sql.contains("\"arguments\""), "no JSON tool-call example for Qwen XML: {sql}");

        let format = build_format_instructions(NATIVE, Some(ToolFormat::QwenXml)).unwrap();
        assert!(format.contains("<function=tool_name>"), "{format}");
        assert!(!format.contains("\"arguments\""), "{format}");
    }

    #[test]
    fn hermes_json_models_keep_json_tool_instructions() {
        // Phi-4-mini / Qwen2.5 / Qwen3: must not regress.
        let sql = build_sql_instructions(NATIVE, Some(ToolFormat::Hermes), Some("t"));
        assert!(sql.contains(r#"<tool_call>{"name": "sql_select""#), "{sql}");
        assert!(!sql.contains("<function="), "{sql}");

        let format = build_format_instructions(NATIVE, Some(ToolFormat::Hermes)).unwrap();
        assert!(format.contains(r#"<tool_call>{"name": "tool_name""#), "{format}");
    }

    #[test]
    fn effective_format_maps_model_format() {
        assert_eq!(
            resolve_effective_format(NATIVE, Some(ToolFormat::QwenXml)),
            ToolCallFormatName::QwenXml
        );
        assert_eq!(
            resolve_effective_format(NATIVE, Some(ToolFormat::Hermes)),
            ToolCallFormatName::Hermes
        );
        // An explicit user-chosen primary format is never overridden.
        assert_eq!(
            resolve_effective_format(ToolCallFormatName::PureJson, Some(ToolFormat::QwenXml)),
            ToolCallFormatName::PureJson
        );
    }
}
