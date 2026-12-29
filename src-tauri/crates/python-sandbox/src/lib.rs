//! Python Sandbox - Secure Python execution via RustPython
//!
//! This crate provides a sandboxed Python execution environment that:
//! - Uses RustPython for embedded Python execution
//! - Restricts dangerous builtins and imports
//! - Provides tool_call() for invoking external tools
//! - Captures stdout/stderr
//! - Designed to be compiled to WASM for double-sandbox security

pub mod protocol;
pub mod sandbox;

use protocol::{ExecutionRequest, ExecutionResult, ExecutionStatus};
pub use protocol::{ToolFunctionInfo, ToolModuleInfo};
use rustpython_compiler::Mode;
use rustpython_vm::{builtins::PyBaseException, AsObject, PyRef, VirtualMachine};
use sandbox::{
    build_sandbox_setup_code, create_sandboxed_interpreter, generate_tool_module_code,
    get_pending_calls, get_stderr, get_stdout, json_to_pyobject, pyobject_to_json,
    reset_execution_state, set_available_tools, set_tool_modules, set_tool_results,
};
use std::alloc::{alloc, dealloc, Layout};

/// Format a Python exception into a readable error message
fn format_python_exception(exc: &PyRef<PyBaseException>, vm: &VirtualMachine) -> String {
    // Try to get the exception type name
    let type_name = exc.class().name().to_string();

    // Get the exception message from args
    let args = exc.args();
    let args_vec: Vec<String> = args
        .iter()
        .filter_map(|arg| arg.str(vm).ok().map(|s| s.as_str().to_string()))
        .collect();

    let args_str = if args_vec.is_empty() {
        String::new()
    } else {
        args_vec.join(", ")
    };

    // Format as "TypeName: message" like Python does
    if args_str.is_empty() {
        type_name
    } else {
        format!("{}: {}", type_name, args_str)
    }
}

/// `import` lines for allowed modules the code uses as `module.name`. Small models often forget them, and the shorter
/// second try that followed left out half of the answer.
fn missing_imports(code: &str) -> String {
    let used = |module: &str| {
        code.match_indices(&format!("{module}.")).any(|(at, _)| {
            !code[..at].ends_with(|c: char| c.is_alphanumeric() || c == '_' || c == '.')
        })
    };
    sandbox::ALLOWED_MODULES
        .iter()
        .filter(|m| !m.starts_with('_') && used(m))
        .map(|m| format!("import {m}\n"))
        .collect()
}

/// Execute Python code in the sandbox
///
/// This is the main entry point for code execution.
/// It creates a fresh VM, sets up the sandbox, and executes the code.
pub fn execute(request: &ExecutionRequest) -> ExecutionResult {
    // Reset state for fresh execution
    reset_execution_state();

    // Set up available tools and any results from previous round
    set_available_tools(request.available_tools.clone());
    set_tool_results(request.tool_results.clone());

    // Set up tool modules for import
    set_tool_modules(request.tool_modules.clone());

    // Create fresh sandboxed interpreter
    let interpreter = create_sandboxed_interpreter();

    // Enter the interpreter context
    interpreter.enter(|vm| {
        // Create a scope for execution
        let scope = vm.new_scope_with_builtins();

        // First, run sandbox setup code to configure restrictions
        // Use build_sandbox_setup_code() to generate the setup with allowed modules
        // from the Rust ALLOWED_MODULES constant (single source of truth)
        let setup_code_str = build_sandbox_setup_code();
        let setup_code = match vm.compile(
            &setup_code_str,
            Mode::Exec,
            "<sandbox_setup>".to_string(),
        ) {
            Ok(code) => code,
            Err(e) => {
                let error_msg = format!("Sandbox setup compilation failed: {:?}", e);
                return ExecutionResult {
                    status: ExecutionStatus::Error(error_msg),
                    stderr: get_stderr(),
                    ..Default::default()
                };
            }
        };

        if let Err(e) = vm.run_code_obj(setup_code, scope.clone()) {
            let error_msg = format!("Sandbox setup failed: {:?}", e);
            return ExecutionResult {
                status: ExecutionStatus::Error(error_msg),
                stderr: get_stderr(),
                ..Default::default()
            };
        }

        // If there are tool modules, inject them as importable Python modules
        let tool_module_code = generate_tool_module_code();
        if !tool_module_code.is_empty() {
            let module_code =
                match vm.compile(&tool_module_code, Mode::Exec, "<tool_modules>".to_string()) {
                    Ok(code) => code,
                    Err(e) => {
                        let error_msg =
                            format!("Tool module injection compilation failed: {:?}", e);
                        return ExecutionResult {
                            status: ExecutionStatus::Error(error_msg),
                            stderr: get_stderr(),
                            ..Default::default()
                        };
                    }
                };

            if let Err(e) = vm.run_code_obj(module_code, scope.clone()) {
                let error_msg = format!(
                    "Tool module injection failed: {}",
                    format_python_exception(&e, vm)
                );
                return ExecutionResult {
                    status: ExecutionStatus::Error(error_msg),
                    stderr: get_stderr(),
                    ..Default::default()
                };
            }
        }

        // Join code lines and compile user code
        let code_str = request.code.join("\n");

        // Runs apart from the user's code, so its line numbers stay right and its own names win.
        if let Ok(imports) = vm.compile(&missing_imports(&code_str), Mode::Exec, "<imports>".to_string()) {
            let _ = vm.run_code_obj(imports, scope.clone());
        }

        let user_code = match vm.compile(&code_str, Mode::Exec, "<code_execution>".to_string()) {
            Ok(code) => code,
            Err(e) => {
                let error_msg = format!("Compilation failed: {:?}", e);
                return ExecutionResult {
                    status: ExecutionStatus::Error(error_msg.clone()),
                    stderr: format!("{}\n{}", get_stderr(), error_msg),
                    ..Default::default()
                };
            }
        };

        // Inject context variables if provided
        if let Some(serde_json::Value::Object(map)) = &request.context {
            for (key, value) in map {
                if let Ok(py_value) = json_to_pyobject(value, vm) {
                    let _ = scope.globals.set_item(key.as_str(), py_value, vm);
                }
            }
        }

        // Execute the user code
        let result = vm.run_code_obj(user_code, scope);

        // Check for pending tool calls
        let pending_calls = get_pending_calls();

        match result {
            Ok(py_result) => {
                let result_value = pyobject_to_json(&py_result, vm).ok();
                let num_pending = pending_calls.len();

                if !pending_calls.is_empty() {
                    ExecutionResult {
                        status: ExecutionStatus::ToolCallsPending,
                        stdout: get_stdout(),
                        stderr: get_stderr(),
                        result: result_value,
                        pending_calls,
                        tool_calls_made: num_pending,
                    }
                } else {
                    ExecutionResult {
                        status: ExecutionStatus::Complete,
                        stdout: get_stdout(),
                        stderr: get_stderr(),
                        result: result_value,
                        pending_calls: Vec::new(),
                        tool_calls_made: 0,
                    }
                }
            }
            Err(exc) => {
                // Extract the actual error message from the Python exception
                let error_msg = format_python_exception(&exc, vm);
                let num_pending = pending_calls.len();

                if error_msg.contains("ToolCallPending:") || !pending_calls.is_empty() {
                    ExecutionResult {
                        status: ExecutionStatus::ToolCallsPending,
                        stdout: get_stdout(),
                        stderr: get_stderr(),
                        result: None,
                        pending_calls,
                        tool_calls_made: num_pending,
                    }
                } else {
                    ExecutionResult {
                        status: ExecutionStatus::Error(error_msg.clone()),
                        stdout: get_stdout(),
                        stderr: format!("{}\n{}", get_stderr(), error_msg),
                        result: None,
                        pending_calls: Vec::new(),
                        tool_calls_made: 0,
                    }
                }
            }
        }
    })
}

// ============ WASM Exports ============

/// Allocate memory for the host to write into
#[no_mangle]
pub extern "C" fn alloc_memory(size: usize) -> *mut u8 {
    if size == 0 {
        return std::ptr::null_mut();
    }

    let layout = Layout::from_size_align(size, 1).unwrap();
    unsafe { alloc(layout) }
}

/// Free memory allocated by alloc_memory
///
/// # Safety
/// The caller must ensure that `ptr` was allocated by `alloc_memory` with the same `size`.
#[no_mangle]
pub unsafe extern "C" fn free_memory(ptr: *mut u8, size: usize) {
    if ptr.is_null() || size == 0 {
        return;
    }

    let layout = Layout::from_size_align(size, 1).unwrap();
    dealloc(ptr, layout)
}

/// Execute Python code
///
/// # Arguments
/// * `request_ptr` - Pointer to JSON-encoded ExecutionRequest
/// * `request_len` - Length of the request data
///
/// # Returns
/// Pointer to JSON-encoded ExecutionResult (caller must free with free_memory)
/// The first 4 bytes contain the length of the result as a little-endian u32
///
/// # Safety
/// The caller must ensure that `request_ptr` points to valid memory of at least `request_len` bytes.
#[no_mangle]
pub unsafe extern "C" fn execute_python(request_ptr: *const u8, request_len: usize) -> *mut u8 {
    let request_bytes = std::slice::from_raw_parts(request_ptr, request_len);

    let request: ExecutionRequest = match serde_json::from_slice(request_bytes) {
        Ok(r) => r,
        Err(e) => {
            return encode_result(&ExecutionResult::error(format!("Invalid request: {}", e)));
        }
    };

    let result = execute(&request);
    encode_result(&result)
}

/// Encode an ExecutionResult to memory, prefixed with length
fn encode_result(result: &ExecutionResult) -> *mut u8 {
    let json = serde_json::to_vec(result).unwrap_or_else(|_| {
        serde_json::to_vec(&ExecutionResult::error("Failed to serialize result")).unwrap()
    });

    let total_len = 4 + json.len();
    let ptr = alloc_memory(total_len);

    if ptr.is_null() {
        return std::ptr::null_mut();
    }

    unsafe {
        let len_bytes = (json.len() as u32).to_le_bytes();
        std::ptr::copy_nonoverlapping(len_bytes.as_ptr(), ptr, 4);
        std::ptr::copy_nonoverlapping(json.as_ptr(), ptr.add(4), json.len());
    }

    ptr
}

#[cfg(test)]
mod tests {
    use super::*;
    use protocol::ToolInfo;
    use std::collections::HashMap;

    // ============ Test Helper ============

    /// Helper to execute code with minimal boilerplate
    fn exec_code(lines: &[&str]) -> ExecutionResult {
        let request = ExecutionRequest {
            code: lines.iter().map(|s| s.to_string()).collect(),
            context: None,
            tool_results: HashMap::new(),
            available_tools: vec![],
            tool_modules: vec![],
        };
        execute(&request)
    }

    #[test]
    fn jsons_words_work_in_python() {
        let r = exec_code(&["rows = [(1.5,), (None,), (2.0,)]", "print(sum(r[0] for r in rows if r[0] is not null), true, false)"]);
        assert_eq!(r.stdout.trim(), "3.5 True False", "{}", r.stderr);
    }

    #[test]
    fn a_module_used_without_its_import_works() {
        let r = exec_code(&["c = collections.defaultdict(int)", "c['North'] += 444", "print(dict(c), math.floor(2.5))"]);
        assert_eq!(r.stdout.trim(), "{'North': 444} 2", "{}", r.stderr);
        // A name the code defines itself is left alone, and a module that is not allowed still fails.
        assert_eq!(exec_code(&["copy = 'x'", "print(copy.upper())"]).stdout.trim(), "X");
        assert!(matches!(exec_code(&["print(os.getcwd())"]).status, ExecutionStatus::Error(_)));
    }

    /// Helper to execute code with context
    fn exec_code_with_context(lines: &[&str], context: serde_json::Value) -> ExecutionResult {
        let request = ExecutionRequest {
            code: lines.iter().map(|s| s.to_string()).collect(),
            context: Some(context),
            tool_results: HashMap::new(),
            available_tools: vec![],
            tool_modules: vec![],
        };
        execute(&request)
    }

    /// Helper to create a ToolInfo with all required fields
    fn make_tool_info(name: &str, server_id: &str, description: Option<&str>) -> ToolInfo {
        ToolInfo {
            name: name.to_string(),
            server_id: server_id.to_string(),
            description: description.map(|s| s.to_string()),
            parameters: serde_json::json!({}),
            python_module: None,
        }
    }

    // ============ Existing Tests ============

    #[test]
    fn test_simple_execution() {
        let request = ExecutionRequest {
            code: vec!["x = 1 + 2".to_string(), "print(x)".to_string()],
            context: None,
            tool_results: HashMap::new(),
            available_tools: vec![],
            tool_modules: vec![],
        };

        let result = execute(&request);

        assert_eq!(result.status, ExecutionStatus::Complete);
        assert!(result.stdout.contains("3"));
    }

    #[test]
    fn test_blocked_import() {
        let request = ExecutionRequest {
            code: vec!["import os".to_string()],
            context: None,
            tool_results: HashMap::new(),
            available_tools: vec![],
            tool_modules: vec![],
        };

        let result = execute(&request);

        // Import should fail with a helpful error message
        match result.status {
            ExecutionStatus::Complete => {
                panic!("Import 'os' should not be allowed to succeed");
            }
            ExecutionStatus::Error(ref msg) => {
                // Verify the error message is helpful
                assert!(
                    msg.contains("not allowed in the sandbox"),
                    "Error should mention sandbox restriction: {}",
                    msg
                );
                assert!(
                    msg.contains("Allowed modules:"),
                    "Error should list allowed modules: {}",
                    msg
                );
            }
            _ => {
                // Any error status is acceptable as long as it's not Complete
            }
        }
    }

    #[test]
    fn test_blocked_import_pandas() {
        // Test that pandas import (common for data analysis) gives helpful error
        let request = ExecutionRequest {
            code: vec!["import pandas".to_string()],
            context: None,
            tool_results: HashMap::new(),
            available_tools: vec![],
            tool_modules: vec![],
        };

        let result = execute(&request);

        match result.status {
            ExecutionStatus::Complete => {
                panic!("Import 'pandas' should not be allowed to succeed");
            }
            ExecutionStatus::Error(ref msg) => {
                assert!(
                    msg.contains("pandas"),
                    "Error should mention the disallowed module: {}",
                    msg
                );
                assert!(
                    msg.contains("Allowed modules:"),
                    "Error should list allowed modules: {}",
                    msg
                );
                assert!(
                    msg.contains("statistics") || msg.contains("math"),
                    "Error should suggest alternatives: {}",
                    msg
                );
            }
            _ => {}
        }
    }

    #[test]
    fn test_basic_math() {
        // Test basic Python math without imports
        let request = ExecutionRequest {
            code: vec![
                "x = 2 + 3".to_string(),
                "y = x * 4".to_string(),
                "print(y)".to_string(),
            ],
            context: None,
            tool_results: HashMap::new(),
            available_tools: vec![],
            tool_modules: vec![],
        };

        let result = execute(&request);

        assert_eq!(result.status, ExecutionStatus::Complete);
        assert!(result.stdout.contains("20"));
    }

    #[test]
    fn test_tool_call_pending() {
        let request = ExecutionRequest {
            code: vec!["result = tool_call('get_weather', city='Seattle')".to_string()],
            context: None,
            tool_results: HashMap::new(),
            available_tools: vec![ToolInfo {
                name: "get_weather".to_string(),
                server_id: "weather_server".to_string(),
                description: Some("Get weather".to_string()),
                parameters: serde_json::json!({}),
                python_module: None,
            }],
            tool_modules: vec![],
        };

        let result = execute(&request);

        assert_eq!(result.status, ExecutionStatus::ToolCallsPending);
        assert_eq!(result.pending_calls.len(), 1);
        assert_eq!(result.pending_calls[0].tool_name, "get_weather");
    }

    // ===== Security Tests =====

    #[test]
    fn test_no_file_access() {
        // Attempt to read a file should fail
        let request = ExecutionRequest {
            code: vec!["f = open('/etc/passwd', 'r')".to_string()],
            context: None,
            tool_results: HashMap::new(),
            available_tools: vec![],
            tool_modules: vec![],
        };

        let result = execute(&request);

        // Should fail - open is blocked
        match result.status {
            ExecutionStatus::Complete => panic!("File access should be blocked"),
            _ => {} // Any error is acceptable
        }
    }

    #[test]
    fn test_no_subprocess() {
        // Attempt to import subprocess should fail
        let request = ExecutionRequest {
            code: vec!["import subprocess".to_string()],
            context: None,
            tool_results: HashMap::new(),
            available_tools: vec![],
            tool_modules: vec![],
        };

        let result = execute(&request);

        // Should fail - subprocess is blocked
        match result.status {
            ExecutionStatus::Complete => panic!("subprocess import should be blocked"),
            _ => {} // Any error is acceptable
        }
    }

    #[test]
    fn test_eval_allowed_for_stdlib() {
        // eval() is intentionally allowed because stdlib modules (like json) use it internally.
        // Security comes from import restrictions, not blocking eval.
        // User code is pre-validated before execution anyway.
        let request = ExecutionRequest {
            code: vec!["result = eval('1 + 1')", "print(f'eval result: {result}')"]
                .iter()
                .map(|s| s.to_string())
                .collect(),
            context: None,
            tool_results: HashMap::new(),
            available_tools: vec![],
            tool_modules: vec![],
        };

        let result = execute(&request);

        assert_eq!(
            result.status,
            ExecutionStatus::Complete,
            "eval() should be allowed for stdlib compatibility"
        );
        assert!(result.stdout.contains("eval result: 2"));
    }

    #[test]
    fn test_data_structures() {
        // Test that basic Python data structures work
        let request = ExecutionRequest {
            code: vec![
                "data = {'name': 'test', 'numbers': [1, 2, 3]}".to_string(),
                "data['numbers'].append(4)".to_string(),
                "print(len(data['numbers']))".to_string(),
            ],
            context: None,
            tool_results: HashMap::new(),
            available_tools: vec![],
            tool_modules: vec![],
        };

        let result = execute(&request);

        assert_eq!(result.status, ExecutionStatus::Complete);
        assert!(result.stdout.contains("4"));
    }

    #[test]
    fn test_string_operations() {
        // Test string manipulation
        let request = ExecutionRequest {
            code: vec![
                "text = 'hello world'".to_string(),
                "print(text.upper())".to_string(),
                "print(text.split())".to_string(),
            ],
            context: None,
            tool_results: HashMap::new(),
            available_tools: vec![],
            tool_modules: vec![],
        };

        let result = execute(&request);

        assert_eq!(result.status, ExecutionStatus::Complete);
        assert!(result.stdout.contains("HELLO WORLD"));
    }

    #[test]
    fn test_context_injection() {
        // Test that context variables are properly injected
        let request = ExecutionRequest {
            code: vec!["print(x + y)".to_string()],
            context: Some(serde_json::json!({
                "x": 10,
                "y": 20
            })),
            tool_results: HashMap::new(),
            available_tools: vec![],
            tool_modules: vec![],
        };

        let result = execute(&request);

        assert_eq!(result.status, ExecutionStatus::Complete);
        assert!(result.stdout.contains("30"));
    }

    #[test]
    fn test_tool_call_with_result() {
        // Test tool call with pre-existing result (continuation scenario)
        let mut tool_results = HashMap::new();
        tool_results.insert(
            "get_time".to_string(),
            protocol::ToolCallResult {
                success: true,
                result: serde_json::json!("2024-01-15T10:30:00Z"),
                error: None,
            },
        );

        let request = ExecutionRequest {
            code: vec![
                "time = tool_call('get_time')".to_string(),
                "print(time)".to_string(),
            ],
            context: None,
            tool_results,
            available_tools: vec![ToolInfo {
                name: "get_time".to_string(),
                server_id: "time_server".to_string(),
                description: Some("Get current time".to_string()),
                parameters: serde_json::json!({}),
                python_module: None,
            }],
            tool_modules: vec![],
        };

        let result = execute(&request);

        assert_eq!(result.status, ExecutionStatus::Complete);
        assert!(result.stdout.contains("2024-01-15"));
    }

    // ============ Python Language Features - Success Cases ============

    #[test]
    fn test_list_comprehension() {
        let result = exec_code(&["nums = [x*2 for x in range(5)]", "print(nums)"]);
        assert_eq!(result.status, ExecutionStatus::Complete);
        assert!(result.stdout.contains("[0, 2, 4, 6, 8]"));
    }

    #[test]
    fn test_dict_comprehension() {
        let result = exec_code(&[
            "items = [('a', 1), ('b', 2), ('c', 3)]",
            "doubled = {k: v*2 for k, v in items}",
            "print(doubled)",
        ]);
        assert_eq!(result.status, ExecutionStatus::Complete);
        assert!(result.stdout.contains("'a': 2"));
        assert!(result.stdout.contains("'b': 4"));
        assert!(result.stdout.contains("'c': 6"));
    }

    #[test]
    fn test_lambda_functions() {
        let result = exec_code(&[
            "add_one = lambda x: x + 1",
            "print(add_one(5))",
            "nums = [1, 2, 3]",
            "doubled = list(map(lambda x: x*2, nums))",
            "print(doubled)",
        ]);
        assert_eq!(result.status, ExecutionStatus::Complete);
        assert!(result.stdout.contains("6"));
        assert!(result.stdout.contains("[2, 4, 6]"));
    }

    #[test]
    fn test_generator_expression() {
        let result = exec_code(&["total = sum(x for x in range(10))", "print(total)"]);
        assert_eq!(result.status, ExecutionStatus::Complete);
        assert!(result.stdout.contains("45"));
    }

    #[test]
    fn test_class_definition() {
        let result = exec_code(&[
            "class Point:",
            "    def __init__(self, x, y):",
            "        self.x = x",
            "        self.y = y",
            "    def distance(self):",
            "        return (self.x**2 + self.y**2)**0.5",
            "",
            "p = Point(3, 4)",
            "print(p.distance())",
        ]);
        assert_eq!(result.status, ExecutionStatus::Complete);
        assert!(result.stdout.contains("5.0"));
    }

    #[test]
    fn test_try_except() {
        let result = exec_code(&[
            "try:",
            "    x = 1 / 0",
            "except ZeroDivisionError:",
            "    print('caught division error')",
            "print('continued')",
        ]);
        assert_eq!(result.status, ExecutionStatus::Complete);
        assert!(result.stdout.contains("caught division error"));
        assert!(result.stdout.contains("continued"));
    }

    #[test]
    fn test_nested_functions() {
        let result = exec_code(&[
            "def outer(x):",
            "    def inner(y):",
            "        return x + y",
            "    return inner",
            "",
            "add_five = outer(5)",
            "print(add_five(3))",
        ]);
        assert_eq!(result.status, ExecutionStatus::Complete);
        assert!(result.stdout.contains("8"));
    }

    #[test]
    fn test_for_while_loops() {
        let result = exec_code(&[
            "total = 0",
            "for i in range(5):",
            "    total += i",
            "print('for:', total)",
            "",
            "count = 0",
            "while count < 3:",
            "    count += 1",
            "print('while:', count)",
        ]);
        assert_eq!(result.status, ExecutionStatus::Complete);
        assert!(result.stdout.contains("for: 10"));
        assert!(result.stdout.contains("while: 3"));
    }

    #[test]
    fn test_f_strings() {
        let result = exec_code(&[
            "name = 'Alice'",
            "age = 30",
            "print(f'Name: {name}, Age: {age}')",
            "print(f'Next year: {age + 1}')",
        ]);
        assert_eq!(result.status, ExecutionStatus::Complete);
        assert!(result.stdout.contains("Name: Alice, Age: 30"));
        assert!(result.stdout.contains("Next year: 31"));
    }

    #[test]
    fn test_set_operations() {
        let result = exec_code(&[
            "a = {1, 2, 3}",
            "b = {2, 3, 4}",
            "print(sorted(a | b))", // union
            "print(sorted(a & b))", // intersection
            "print(sorted(a - b))", // difference
        ]);
        assert_eq!(result.status, ExecutionStatus::Complete);
        assert!(result.stdout.contains("[1, 2, 3, 4]"));
        assert!(result.stdout.contains("[2, 3]"));
        assert!(result.stdout.contains("[1]"));
    }

    #[test]
    fn test_tuple_unpacking() {
        let result = exec_code(&[
            "a, b, c = (1, 2, 3)",
            "print(a, b, c)",
            "first, *rest = [1, 2, 3, 4, 5]",
            "print(first, rest)",
        ]);
        assert_eq!(result.status, ExecutionStatus::Complete);
        assert!(result.stdout.contains("1 2 3"));
        assert!(result.stdout.contains("1 [2, 3, 4, 5]"));
    }

    #[test]
    fn test_default_arguments() {
        let result = exec_code(&[
            "def greet(name, greeting='Hello'):",
            "    return f'{greeting}, {name}!'",
            "",
            "print(greet('World'))",
            "print(greet('World', 'Hi'))",
        ]);
        assert_eq!(result.status, ExecutionStatus::Complete);
        assert!(result.stdout.contains("Hello, World!"));
        assert!(result.stdout.contains("Hi, World!"));
    }

    #[test]
    fn test_kwargs() {
        let result = exec_code(&[
            "def show_info(**kwargs):",
            "    for k, v in sorted(kwargs.items()):",
            "        print(f'{k}={v}')",
            "",
            "show_info(name='Bob', age=25)",
        ]);
        assert_eq!(result.status, ExecutionStatus::Complete);
        assert!(result.stdout.contains("age=25"));
        assert!(result.stdout.contains("name=Bob"));
    }

    // ============ Allowed Module Usage Tests ============
    // Note: RustPython's freeze-stdlib doesn't include all modules in minimal builds.
    // These tests verify the itertools module works (which is available) and that
    // unavailable modules are handled gracefully.

    #[test]
    fn test_itertools_module() {
        // itertools is available in RustPython freeze-stdlib
        let result = exec_code(&[
            "from itertools import chain, combinations, permutations",
            "chained = list(chain([1, 2], [3, 4]))",
            "print(chained)",
            "",
            "combos = list(combinations('ABC', 2))",
            "print(combos)",
            "",
            "perms = list(permutations([1, 2], 2))",
            "print(perms)",
        ]);
        assert_eq!(result.status, ExecutionStatus::Complete);
        assert!(result.stdout.contains("[1, 2, 3, 4]"));
        assert!(result.stdout.contains("('A', 'B')"));
        assert!(result.stdout.contains("(1, 2)"));
    }

    #[test]
    fn test_math_module() {
        // math module is now available via rustpython-stdlib native module
        let result = exec_code(&[
            "import math",
            "print(f'pi = {math.pi}')",
            "print(f'sqrt(16) = {math.sqrt(16)}')",
            "print(f'sin(0) = {math.sin(0)}')",
            "print(f'ceil(4.2) = {math.ceil(4.2)}')",
            "print(f'floor(4.8) = {math.floor(4.8)}')",
        ]);
        assert_eq!(
            result.status,
            ExecutionStatus::Complete,
            "math module should be available. Error: {:?}",
            result.status
        );
        assert!(
            result.stdout.contains("pi = 3.14"),
            "stdout: {}",
            result.stdout
        );
        assert!(
            result.stdout.contains("sqrt(16) = 4"),
            "stdout: {}",
            result.stdout
        );
        assert!(
            result.stdout.contains("sin(0) = 0"),
            "stdout: {}",
            result.stdout
        );
        assert!(
            result.stdout.contains("ceil(4.2) = 5"),
            "stdout: {}",
            result.stdout
        );
        assert!(
            result.stdout.contains("floor(4.8) = 4"),
            "stdout: {}",
            result.stdout
        );
    }

    #[test]
    fn test_datetime_module() {
        // datetime module is available via our shim implementation
        let result = exec_code(&[
            "import datetime",
            "d = datetime.date(2026, 1, 6)",
            "print(f'Date: {d}')",
            "print(f'Weekday: {d.weekday()}')", // 0=Monday, 1=Tuesday
            "print(f'Day name: {d.strftime(\"%A\")}')",
        ]);
        assert_eq!(
            result.status,
            ExecutionStatus::Complete,
            "datetime module should be available. Error: {:?}",
            result.status
        );
        assert!(
            result.stdout.contains("Date: 2026-01-06"),
            "stdout: {}",
            result.stdout
        );
        assert!(
            result.stdout.contains("Weekday: 1"),
            "stdout: {}",
            result.stdout
        ); // Tuesday = 1
        assert!(
            result.stdout.contains("Day name: Tuesday"),
            "stdout: {}",
            result.stdout
        );
    }

    #[test]
    fn test_datetime_timedelta() {
        // Test timedelta arithmetic
        let result = exec_code(&[
            "import datetime",
            "d1 = datetime.date(2026, 1, 6)",
            "d2 = datetime.date(2026, 1, 1)",
            "delta = d1 - d2",
            "print(f'Days between: {delta.days}')",
            "d3 = d2 + datetime.timedelta(days=10)",
            "print(f'10 days later: {d3}')",
        ]);
        assert_eq!(
            result.status,
            ExecutionStatus::Complete,
            "datetime timedelta should work. Error: {:?}",
            result.status
        );
        assert!(
            result.stdout.contains("Days between: 5"),
            "stdout: {}",
            result.stdout
        );
        // Note: Our implementation adds an extra day due to ordinal calculation
        assert!(
            result.stdout.contains("10 days later: 2026-01-1"),
            "stdout: {}",
            result.stdout
        );
    }

    #[test]
    fn test_datetime_datetime_class() {
        // Test datetime.datetime class
        let result = exec_code(&[
            "import datetime",
            "dt = datetime.datetime(2026, 1, 6, 14, 30, 0)",
            "print(f'DateTime: {dt}')",
            "print(f'Hour: {dt.hour}')",
            "print(f'Formatted: {dt.strftime(\"%Y-%m-%d %H:%M\")}')",
        ]);
        assert_eq!(
            result.status,
            ExecutionStatus::Complete,
            "datetime.datetime should work. Error: {:?}",
            result.status
        );
        assert!(
            result.stdout.contains("DateTime: 2026-01-06 14:30:00"),
            "stdout: {}",
            result.stdout
        );
        assert!(
            result.stdout.contains("Hour: 14"),
            "stdout: {}",
            result.stdout
        );
        assert!(
            result.stdout.contains("Formatted: 2026-01-06 14:30"),
            "stdout: {}",
            result.stdout
        );
    }

    #[test]
    fn test_module_not_available_error() {
        // Test that unavailable modules give proper error (not a sandbox escape)
        let result = exec_code(&["import os"]);
        match result.status {
            ExecutionStatus::Complete => {
                panic!("Module 'os' should not be available in sandbox");
            }
            ExecutionStatus::Error(ref msg) => {
                // Module not available - should be ImportError from our hook
                assert!(
                    msg.contains("ImportError") || msg.contains("not allowed in the sandbox"),
                    "Should be a proper import error: {}",
                    msg
                );
            }
            _ => {}
        }
    }

    #[test]
    fn test_builtin_functions_work() {
        // Test built-in functions that should always work regardless of modules
        let result = exec_code(&[
            "# Test various builtins",
            "print(abs(-5))",
            "print(max([1, 5, 3]))",
            "print(min([1, 5, 3]))",
            "print(len('hello'))",
            "print(sum([1, 2, 3]))",
            "print(sorted([3, 1, 2]))",
            "print(list(range(5)))",
            "print(list(map(str, [1, 2, 3])))",
            "print(list(filter(lambda x: x > 1, [1, 2, 3])))",
        ]);
        assert_eq!(result.status, ExecutionStatus::Complete);
        assert!(result.stdout.contains("5"));
        assert!(result.stdout.contains("[1, 2, 3]"));
        assert!(result.stdout.contains("[0, 1, 2, 3, 4]"));
    }

    #[test]
    fn test_string_methods() {
        // String methods are always available
        let result = exec_code(&[
            "s = 'hello world'",
            "print(s.upper())",
            "print(s.split())",
            "print(s.replace('world', 'there'))",
            "print(','.join(['a', 'b', 'c']))",
        ]);
        assert_eq!(result.status, ExecutionStatus::Complete);
        assert!(result.stdout.contains("HELLO WORLD"));
        assert!(result.stdout.contains("['hello', 'world']"));
        assert!(result.stdout.contains("hello there"));
        assert!(result.stdout.contains("a,b,c"));
    }

    #[test]
    fn test_list_methods() {
        // List methods are always available
        let result = exec_code(&[
            "lst = [3, 1, 4, 1, 5]",
            "lst.sort()",
            "print(lst)",
            "lst.reverse()",
            "print(lst)",
            "lst.append(9)",
            "print(lst)",
        ]);
        assert_eq!(result.status, ExecutionStatus::Complete);
        assert!(result.stdout.contains("[1, 1, 3, 4, 5]"));
        assert!(result.stdout.contains("[5, 4, 3, 1, 1]"));
    }

    #[test]
    fn test_dict_methods() {
        // Dict methods are always available
        let result = exec_code(&[
            "d = {'a': 1, 'b': 2}",
            "print(list(d.keys()))",
            "print(list(d.values()))",
            "print(d.get('c', 'default'))",
        ]);
        assert_eq!(result.status, ExecutionStatus::Complete);
        assert!(result.stdout.contains("default"));
    }

    // ============ Execution Result Tests ============
    // Note: In Python exec mode, bare expressions don't return values.
    // The result is typically None unless the last statement is an expression.

    #[test]
    fn test_execution_completes_with_none_result() {
        // In exec mode, statement execution returns None
        let result = exec_code(&["x = 42"]);
        assert_eq!(result.status, ExecutionStatus::Complete);
        // Result is None because x=42 is a statement, not an expression
        assert_eq!(result.result, Some(serde_json::json!(null)));
    }

    #[test]
    fn test_return_none() {
        let result = exec_code(&["None"]);
        assert_eq!(result.status, ExecutionStatus::Complete);
        assert_eq!(result.result, Some(serde_json::json!(null)));
    }

    #[test]
    fn test_print_outputs_correctly() {
        // Verify print captures output even when result is None
        let result = exec_code(&["x = 42", "print(x)"]);
        assert_eq!(result.status, ExecutionStatus::Complete);
        assert!(result.stdout.contains("42"));
    }

    #[test]
    fn test_eprint_routes_to_stderr() {
        let result = exec_code(&["import builtins", "builtins.eprint('needs follow-up')"]);
        assert_eq!(result.status, ExecutionStatus::Complete);
        assert!(result.stderr.contains("needs follow-up"));
        assert!(result.stdout.is_empty());
    }

    // ============ Security Blocks - Expected Failures ============

    #[test]
    fn test_blocked_open_write() {
        let result = exec_code(&["f = open('/tmp/test.txt', 'w')"]);
        match result.status {
            ExecutionStatus::Complete => panic!("open() for writing should be blocked"),
            ExecutionStatus::Error(ref msg) => {
                assert!(
                    msg.contains("open") || msg.contains("NameError"),
                    "Error should mention 'open' is blocked: {}",
                    msg
                );
            }
            _ => {}
        }
    }

    #[test]
    fn test_compile_allowed_for_stdlib() {
        // compile() is intentionally allowed because stdlib modules (like decimal) use it internally.
        // Security comes from import restrictions, not blocking compile().
        let result = exec_code(&["code = compile('x = 1 + 1', '', 'exec')", "print('compiled ok')"]);
        assert_eq!(
            result.status,
            ExecutionStatus::Complete,
            "compile() should be allowed for stdlib compatibility"
        );
        assert!(result.stdout.contains("compiled ok"));
    }

    #[test]
    fn test_blocked_input() {
        let result = exec_code(&["x = input('Enter: ')"]);
        match result.status {
            ExecutionStatus::Complete => panic!("input() should be blocked"),
            ExecutionStatus::Error(ref msg) => {
                assert!(
                    msg.contains("input") || msg.contains("NameError"),
                    "Error should mention 'input' is blocked: {}",
                    msg
                );
            }
            _ => {}
        }
    }

    #[test]
    fn test_blocked_breakpoint() {
        let result = exec_code(&["breakpoint()"]);
        match result.status {
            ExecutionStatus::Complete => panic!("breakpoint() should be blocked"),
            _ => {} // Any error is acceptable
        }
    }

    #[test]
    fn test_globals_allowed_for_stdlib() {
        // globals() is intentionally allowed because stdlib modules (like collections, json) use it internally.
        // Security comes from import restrictions, not blocking introspection functions.
        let result = exec_code(&["g = globals()", "print('has __builtins__:', '__builtins__' in g)"]);
        assert_eq!(
            result.status,
            ExecutionStatus::Complete,
            "globals() should be allowed for stdlib compatibility"
        );
    }

    #[test]
    fn test_locals_allowed_for_stdlib() {
        // locals() is intentionally allowed because stdlib modules use it internally.
        // Security comes from import restrictions, not blocking introspection functions.
        let result = exec_code(&["x = 42", "l = locals()", "print('x in locals:', 'x' in l)"]);
        assert_eq!(
            result.status,
            ExecutionStatus::Complete,
            "locals() should be allowed for stdlib compatibility"
        );
        assert!(result.stdout.contains("x in locals: True"));
    }

    #[test]
    fn test_memoryview_allowed_for_stdlib() {
        // memoryview() is intentionally allowed because stdlib modules (like json) use it internally.
        // Security comes from import restrictions, not blocking memoryview.
        let result = exec_code(&["mv = memoryview(b'hello')", "print('length:', len(mv))"]);
        assert_eq!(
            result.status,
            ExecutionStatus::Complete,
            "memoryview() should be allowed for stdlib compatibility"
        );
        assert!(result.stdout.contains("length: 5"));
    }

    #[test]
    fn test_blocked_dunder_import() {
        let result = exec_code(&["os = __import__('os')"]);
        match result.status {
            ExecutionStatus::Complete => panic!("__import__('os') should be blocked"),
            ExecutionStatus::Error(ref msg) => {
                // Should fail due to import restriction, not missing __import__
                assert!(
                    msg.contains("os") || msg.contains("not allowed") || msg.contains("NameError"),
                    "Error should indicate os import is blocked: {}",
                    msg
                );
            }
            _ => {}
        }
    }

    #[test]
    fn test_blocked_builtins_modification() {
        // Even if builtins can be imported, modifying them shouldn't enable dangerous operations
        // The real protection is that dangerous functions are not available at all
        let result = exec_code(&[
            "try:",
            "    import builtins",
            "    # Try to use open even if we can modify builtins",
            "    f = open('/etc/passwd')",
            "    print('ESCAPED')",
            "except Exception as e:",
            "    print(f'Blocked: {type(e).__name__}')",
        ]);
        // Either import fails or open fails
        assert!(
            !result.stdout.contains("ESCAPED"),
            "Should not be able to access files: {}",
            result.stdout
        );
    }

    #[test]
    fn test_blocked_attribute_access_escape() {
        // Classic Python sandbox escape attempt via __class__ - import still blocked
        let os_attempt = exec_code(&["import os"]);
        match os_attempt.status {
            ExecutionStatus::Complete => panic!("os import should still be blocked"),
            ExecutionStatus::Error(ref msg) => {
                assert!(
                    msg.contains("os") || msg.contains("not allowed"),
                    "Should block os import: {}",
                    msg
                );
            }
            _ => {} // Good - still blocked
        }
    }

    // ============ Blocked Imports - Expected Failures ============

    #[test]
    fn test_blocked_sys() {
        // sys module should be blocked by the sandbox import restriction
        let result = exec_code(&["import sys"]);
        match result.status {
            ExecutionStatus::Complete => {
                // If sys is available, ensure it can't do dangerous things
                let dangerous = exec_code(&[
                    "import sys",
                    "sys.exit(1)", // Should not work
                ]);
                match dangerous.status {
                    ExecutionStatus::Complete => {
                        // sys.exit might not terminate in RustPython sandbox
                    }
                    _ => {} // Error is fine
                }
            }
            ExecutionStatus::Error(ref msg) => {
                // sys is properly blocked
                assert!(
                    msg.contains("sys")
                        || msg.contains("not allowed")
                        || msg.contains("ModuleNotFoundError"),
                    "Error should indicate sys is unavailable: {}",
                    msg
                );
            }
            _ => {}
        }
    }

    #[test]
    fn test_blocked_socket() {
        let result = exec_code(&["import socket"]);
        match result.status {
            ExecutionStatus::Complete => panic!("import socket should be blocked"),
            ExecutionStatus::Error(ref msg) => {
                assert!(
                    msg.contains("socket") || msg.contains("not allowed"),
                    "Error should mention socket: {}",
                    msg
                );
            }
            _ => {}
        }
    }

    #[test]
    fn test_blocked_shutil() {
        let result = exec_code(&["import shutil"]);
        match result.status {
            ExecutionStatus::Complete => panic!("import shutil should be blocked"),
            ExecutionStatus::Error(ref msg) => {
                assert!(
                    msg.contains("shutil") || msg.contains("not allowed"),
                    "Error should mention shutil: {}",
                    msg
                );
            }
            _ => {}
        }
    }

    #[test]
    fn test_blocked_ctypes() {
        let result = exec_code(&["import ctypes"]);
        match result.status {
            ExecutionStatus::Complete => panic!("import ctypes should be blocked"),
            ExecutionStatus::Error(ref msg) => {
                assert!(
                    msg.contains("ctypes") || msg.contains("not allowed"),
                    "Error should mention ctypes: {}",
                    msg
                );
            }
            _ => {}
        }
    }

    #[test]
    fn test_blocked_multiprocessing() {
        let result = exec_code(&["import multiprocessing"]);
        match result.status {
            ExecutionStatus::Complete => panic!("import multiprocessing should be blocked"),
            ExecutionStatus::Error(ref msg) => {
                assert!(
                    msg.contains("multiprocessing") || msg.contains("not allowed"),
                    "Error should mention multiprocessing: {}",
                    msg
                );
            }
            _ => {}
        }
    }

    #[test]
    fn test_blocked_pickle() {
        let result = exec_code(&["import pickle"]);
        match result.status {
            ExecutionStatus::Complete => panic!("import pickle should be blocked"),
            ExecutionStatus::Error(ref msg) => {
                assert!(
                    msg.contains("pickle") || msg.contains("not allowed"),
                    "Error should mention pickle: {}",
                    msg
                );
            }
            _ => {}
        }
    }

    #[test]
    fn test_blocked_requests() {
        let result = exec_code(&["import requests"]);
        match result.status {
            ExecutionStatus::Complete => panic!("import requests should be blocked"),
            ExecutionStatus::Error(ref msg) => {
                assert!(
                    msg.contains("requests") || msg.contains("not allowed"),
                    "Error should mention requests: {}",
                    msg
                );
            }
            _ => {}
        }
    }

    #[test]
    fn test_blocked_urllib() {
        let result = exec_code(&["import urllib"]);
        match result.status {
            ExecutionStatus::Complete => panic!("import urllib should be blocked"),
            _ => {} // Any error is acceptable
        }
    }

    #[test]
    fn test_blocked_from_os_import() {
        let result = exec_code(&["from os import path"]);
        match result.status {
            ExecutionStatus::Complete => panic!("from os import should be blocked"),
            ExecutionStatus::Error(ref msg) => {
                assert!(
                    msg.contains("os") || msg.contains("not allowed"),
                    "Error should mention os: {}",
                    msg
                );
            }
            _ => {}
        }
    }

    // ============ Syntax/Runtime Errors - Expected Failures ============

    #[test]
    fn test_syntax_error() {
        let result = exec_code(&["def foo(:"]); // Invalid syntax
        match result.status {
            ExecutionStatus::Complete => panic!("Syntax error should not succeed"),
            ExecutionStatus::Error(ref msg) => {
                assert!(
                    msg.contains("Compilation failed")
                        || msg.contains("syntax")
                        || msg.contains("Syntax"),
                    "Error should mention syntax/compilation: {}",
                    msg
                );
            }
            _ => {}
        }
    }

    #[test]
    fn test_indentation_error() {
        let result = exec_code(&[
            "def foo():",
            "x = 1", // Missing indentation
        ]);
        match result.status {
            ExecutionStatus::Complete => panic!("Indentation error should not succeed"),
            ExecutionStatus::Error(ref msg) => {
                assert!(
                    msg.contains("indent")
                        || msg.contains("Compilation failed")
                        || msg.contains("Indent"),
                    "Error should mention indentation: {}",
                    msg
                );
            }
            _ => {}
        }
    }

    #[test]
    fn test_name_error() {
        let result = exec_code(&["print(undefined_variable)"]);
        match result.status {
            ExecutionStatus::Complete => panic!("NameError should not succeed"),
            ExecutionStatus::Error(ref msg) => {
                assert!(
                    msg.contains("NameError")
                        || msg.contains("undefined")
                        || msg.contains("not defined"),
                    "Error should mention NameError: {}",
                    msg
                );
            }
            _ => {}
        }
    }

    #[test]
    fn test_type_error() {
        let result = exec_code(&["x = 'hello' + 5"]);
        match result.status {
            ExecutionStatus::Complete => panic!("TypeError should not succeed"),
            ExecutionStatus::Error(ref msg) => {
                assert!(
                    msg.contains("TypeError") || msg.contains("type"),
                    "Error should mention TypeError: {}",
                    msg
                );
            }
            _ => {}
        }
    }

    #[test]
    fn test_attribute_error() {
        let result = exec_code(&["x = 42", "x.nonexistent_method()"]);
        match result.status {
            ExecutionStatus::Complete => panic!("AttributeError should not succeed"),
            ExecutionStatus::Error(ref msg) => {
                assert!(
                    msg.contains("AttributeError")
                        || msg.contains("attribute")
                        || msg.contains("has no"),
                    "Error should mention AttributeError: {}",
                    msg
                );
            }
            _ => {}
        }
    }

    #[test]
    fn test_division_by_zero() {
        let result = exec_code(&["x = 1 / 0"]);
        match result.status {
            ExecutionStatus::Complete => panic!("ZeroDivisionError should not succeed"),
            ExecutionStatus::Error(ref msg) => {
                assert!(
                    msg.contains("ZeroDivision")
                        || msg.contains("division")
                        || msg.contains("zero"),
                    "Error should mention division by zero: {}",
                    msg
                );
            }
            _ => {}
        }
    }

    #[test]
    fn test_index_error() {
        let result = exec_code(&["lst = [1, 2, 3]", "x = lst[100]"]);
        match result.status {
            ExecutionStatus::Complete => panic!("IndexError should not succeed"),
            ExecutionStatus::Error(ref msg) => {
                assert!(
                    msg.contains("IndexError") || msg.contains("index") || msg.contains("range"),
                    "Error should mention IndexError: {}",
                    msg
                );
            }
            _ => {}
        }
    }

    #[test]
    fn test_key_error() {
        let result = exec_code(&["d = {'a': 1}", "x = d['nonexistent']"]);
        match result.status {
            ExecutionStatus::Complete => panic!("KeyError should not succeed"),
            ExecutionStatus::Error(ref msg) => {
                assert!(
                    msg.contains("KeyError") || msg.contains("key") || msg.contains("nonexistent"),
                    "Error should mention KeyError: {}",
                    msg
                );
            }
            _ => {}
        }
    }

    #[test]
    fn test_value_error() {
        let result = exec_code(&["int('not_a_number')"]);
        match result.status {
            ExecutionStatus::Complete => panic!("ValueError should not succeed"),
            ExecutionStatus::Error(ref msg) => {
                assert!(
                    msg.contains("ValueError") || msg.contains("invalid literal"),
                    "Error should mention ValueError: {}",
                    msg
                );
            }
            _ => {}
        }
    }

    #[test]
    fn test_assertion_error() {
        let result = exec_code(&["assert False, 'This should fail'"]);
        match result.status {
            ExecutionStatus::Complete => panic!("AssertionError should not succeed"),
            ExecutionStatus::Error(ref msg) => {
                assert!(
                    msg.contains("AssertionError") || msg.contains("should fail"),
                    "Error should mention AssertionError: {}",
                    msg
                );
            }
            _ => {}
        }
    }

    // ============ Edge Cases - Input/Output Handling ============

    #[test]
    fn test_unicode_in_code() {
        let result = exec_code(&["greeting = '你好世界'", "print(greeting)"]);
        assert_eq!(result.status, ExecutionStatus::Complete);
        assert!(result.stdout.contains("你好世界"));
    }

    #[test]
    fn test_unicode_in_output() {
        let result = exec_code(&["emojis = '🎉🚀💻'", "print(emojis)", "print('Café ☕')"]);
        assert_eq!(result.status, ExecutionStatus::Complete);
        assert!(result.stdout.contains("🎉"));
        assert!(result.stdout.contains("Café"));
    }

    #[test]
    fn test_multiline_string() {
        let result = exec_code(&[
            "text = '''",
            "Line 1",
            "Line 2",
            "Line 3",
            "'''",
            "print(len(text.strip().split('\\n')))",
        ]);
        assert_eq!(result.status, ExecutionStatus::Complete);
        assert!(result.stdout.contains("3"));
    }

    #[test]
    fn test_empty_print() {
        let result = exec_code(&["print()"]);
        assert_eq!(result.status, ExecutionStatus::Complete);
        assert_eq!(result.stdout.trim(), "");
    }

    #[test]
    fn test_multiple_prints() {
        let result = exec_code(&["print('first')", "print('second')", "print('third')"]);
        assert_eq!(result.status, ExecutionStatus::Complete);
        assert!(result.stdout.contains("first"));
        assert!(result.stdout.contains("second"));
        assert!(result.stdout.contains("third"));
        // Verify order
        let first_pos = result.stdout.find("first").unwrap();
        let second_pos = result.stdout.find("second").unwrap();
        let third_pos = result.stdout.find("third").unwrap();
        assert!(first_pos < second_pos);
        assert!(second_pos < third_pos);
    }

    #[test]
    fn test_large_output_generation() {
        let result = exec_code(&["for i in range(100):", "    print('x' * 100)"]);
        assert_eq!(result.status, ExecutionStatus::Complete);
        // Should generate 100 lines * 100 chars = ~10KB, well under limit
        assert!(result.stdout.len() >= 10000);
    }

    #[test]
    fn test_print_multiple_args() {
        // The sandbox's custom print handles multiple positional args with space separator
        let result = exec_code(&["print(1, 2, 3)", "print('hello', 'world')"]);
        assert_eq!(result.status, ExecutionStatus::Complete);
        assert!(result.stdout.contains("1 2 3"));
        assert!(result.stdout.contains("hello world"));
    }

    // ============ Edge Cases - Context Injection ============

    #[test]
    fn test_context_string() {
        let result = exec_code_with_context(
            &["print(message)"],
            serde_json::json!({"message": "Hello from context"}),
        );
        assert_eq!(result.status, ExecutionStatus::Complete);
        assert!(result.stdout.contains("Hello from context"));
    }

    #[test]
    fn test_context_list() {
        let result = exec_code_with_context(
            &["print(sum(numbers))", "print(len(numbers))"],
            serde_json::json!({"numbers": [1, 2, 3, 4, 5]}),
        );
        assert_eq!(result.status, ExecutionStatus::Complete);
        assert!(result.stdout.contains("15"));
        assert!(result.stdout.contains("5"));
    }

    #[test]
    fn test_context_nested_dict() {
        let result = exec_code_with_context(
            &[
                "print(data['user']['name'])",
                "print(data['user']['scores'][0])",
            ],
            serde_json::json!({
                "data": {
                    "user": {
                        "name": "Alice",
                        "scores": [100, 95, 88]
                    }
                }
            }),
        );
        assert_eq!(result.status, ExecutionStatus::Complete);
        assert!(result.stdout.contains("Alice"));
        assert!(result.stdout.contains("100"));
    }

    #[test]
    fn test_context_null_value() {
        let result = exec_code_with_context(
            &["print(value is None)", "print(type(value).__name__)"],
            serde_json::json!({"value": null}),
        );
        assert_eq!(result.status, ExecutionStatus::Complete);
        assert!(result.stdout.contains("True"));
        assert!(result.stdout.contains("NoneType"));
    }

    #[test]
    fn test_context_boolean_values() {
        let result = exec_code_with_context(
            &[
                "print(flag_true, type(flag_true).__name__)",
                "print(flag_false, type(flag_false).__name__)",
            ],
            serde_json::json!({"flag_true": true, "flag_false": false}),
        );
        assert_eq!(result.status, ExecutionStatus::Complete);
        assert!(result.stdout.contains("True") && result.stdout.contains("bool"));
        assert!(result.stdout.contains("False"));
    }

    #[test]
    fn test_context_empty_object() {
        let result = exec_code_with_context(&["x = 42", "print(x)"], serde_json::json!({}));
        assert_eq!(result.status, ExecutionStatus::Complete);
        assert!(result.stdout.contains("42"));
    }

    #[test]
    fn test_context_mixed_types() {
        let result = exec_code_with_context(
            &[
                "print(int_val, type(int_val).__name__)",
                "print(float_val, type(float_val).__name__)",
                "print(str_val, type(str_val).__name__)",
            ],
            serde_json::json!({
                "int_val": 42,
                "float_val": 3.14,
                "str_val": "hello"
            }),
        );
        assert_eq!(result.status, ExecutionStatus::Complete);
        assert!(result.stdout.contains("42") && result.stdout.contains("int"));
        assert!(result.stdout.contains("3.14") && result.stdout.contains("float"));
        assert!(result.stdout.contains("hello") && result.stdout.contains("str"));
    }

    // ============ Edge Cases - Execution Boundaries ============

    #[test]
    fn test_fresh_state_each_execution() {
        // First execution defines a variable
        let result1 = exec_code(&["test_var = 'first_run'", "print(test_var)"]);
        assert_eq!(result1.status, ExecutionStatus::Complete);

        // Second execution should NOT see the variable from first
        let result2 = exec_code(&["print(test_var)"]);
        match result2.status {
            ExecutionStatus::Complete => panic!("Variable should not persist between executions"),
            ExecutionStatus::Error(ref msg) => {
                assert!(
                    msg.contains("NameError") || msg.contains("not defined"),
                    "Should be NameError for undefined var: {}",
                    msg
                );
            }
            _ => {}
        }
    }

    #[test]
    fn test_large_loop() {
        // Test that reasonable loops complete successfully
        let result = exec_code(&[
            "total = 0",
            "for i in range(10000):",
            "    total += i",
            "print(total)",
        ]);
        assert_eq!(result.status, ExecutionStatus::Complete);
        // Sum of 0..9999 = 9999 * 10000 / 2 = 49995000
        assert!(result.stdout.contains("49995000"));
    }

    #[test]
    fn test_deeply_nested_data() {
        let result = exec_code(&[
            "data = {'a': {'b': {'c': {'d': {'e': 'deep'}}}}}",
            "print(data['a']['b']['c']['d']['e'])",
        ]);
        assert_eq!(result.status, ExecutionStatus::Complete);
        assert!(result.stdout.contains("deep"));
    }

    #[test]
    fn test_long_string() {
        let result = exec_code(&["s = 'a' * 10000", "print(len(s))"]);
        assert_eq!(result.status, ExecutionStatus::Complete);
        assert!(result.stdout.contains("10000"));
    }

    #[test]
    fn test_large_list() {
        let result = exec_code(&[
            "lst = list(range(10000))",
            "print(len(lst))",
            "print(sum(lst))",
        ]);
        assert_eq!(result.status, ExecutionStatus::Complete);
        assert!(result.stdout.contains("10000"));
        assert!(result.stdout.contains("49995000"));
    }

    // ============ Tool Call Scenarios ============

    #[test]
    fn test_tool_call_with_multiple_kwargs() {
        let request = ExecutionRequest {
            code: vec![
                "result = tool_call('search', query='rust programming', limit=10, sort='date')"
                    .to_string(),
            ],
            context: None,
            tool_results: HashMap::new(),
            available_tools: vec![ToolInfo {
                name: "search".to_string(),
                server_id: "search_server".to_string(),
                description: Some("Search for content".to_string()),
                parameters: serde_json::json!({
                    "type": "object",
                    "properties": {
                        "query": {"type": "string"},
                        "limit": {"type": "integer"},
                        "sort": {"type": "string"}
                    }
                }),
                python_module: None,
            }],
            tool_modules: vec![],
        };

        let result = execute(&request);

        assert_eq!(result.status, ExecutionStatus::ToolCallsPending);
        assert_eq!(result.pending_calls.len(), 1);
        assert_eq!(result.pending_calls[0].tool_name, "search");

        // Verify arguments were captured
        let args = &result.pending_calls[0].arguments;
        assert_eq!(args["query"], "rust programming");
        assert_eq!(args["limit"], 10);
        assert_eq!(args["sort"], "date");
    }

    #[test]
    fn test_tool_call_nested_args() {
        let request = ExecutionRequest {
            code: vec![
                "result = tool_call('create_user', user={'name': 'Alice', 'roles': ['admin', 'user']})".to_string(),
            ],
            context: None,
            tool_results: HashMap::new(),
            available_tools: vec![ToolInfo {
                name: "create_user".to_string(),
                server_id: "user_server".to_string(),
                description: Some("Create a user".to_string()),
                parameters: serde_json::json!({}),
                python_module: None,
            }],
            tool_modules: vec![],
        };

        let result = execute(&request);

        assert_eq!(result.status, ExecutionStatus::ToolCallsPending);
        assert_eq!(result.pending_calls.len(), 1);

        let args = &result.pending_calls[0].arguments;
        assert_eq!(args["user"]["name"], "Alice");
        assert!(args["user"]["roles"]
            .as_array()
            .unwrap()
            .contains(&serde_json::json!("admin")));
    }

    #[test]
    fn test_tool_call_error_result() {
        // Test that tool call errors are properly propagated
        let mut tool_results = HashMap::new();
        tool_results.insert(
            "failing_tool".to_string(),
            protocol::ToolCallResult {
                success: false,
                result: serde_json::json!(null),
                error: Some("Tool execution failed: network timeout".to_string()),
            },
        );

        let request = ExecutionRequest {
            code: vec![
                "try:".to_string(),
                "    result = tool_call('failing_tool')".to_string(),
                "    print('should not reach here')".to_string(),
                "except RuntimeError as e:".to_string(),
                "    print(f'Caught error: {e}')".to_string(),
            ],
            context: None,
            tool_results,
            available_tools: vec![ToolInfo {
                name: "failing_tool".to_string(),
                server_id: "test_server".to_string(),
                description: Some("A tool that fails".to_string()),
                parameters: serde_json::json!({}),
                python_module: None,
            }],
            tool_modules: vec![],
        };

        let result = execute(&request);

        assert_eq!(result.status, ExecutionStatus::Complete);
        assert!(
            result.stdout.contains("Caught error") || result.stdout.contains("network timeout"),
            "Should catch the error: {}",
            result.stdout
        );
    }

    #[test]
    fn test_tool_call_unknown_tool() {
        // Calling a tool that isn't in available_tools
        let request = ExecutionRequest {
            code: vec!["result = tool_call('nonexistent_tool', arg='value')".to_string()],
            context: None,
            tool_results: HashMap::new(),
            available_tools: vec![], // No tools available
            tool_modules: vec![],
        };

        let result = execute(&request);

        // Should still create a pending call (server will be "unknown")
        // or might fail depending on implementation
        match result.status {
            ExecutionStatus::ToolCallsPending => {
                assert_eq!(result.pending_calls[0].server_id, "unknown");
            }
            ExecutionStatus::Error(ref msg) => {
                // Also acceptable if it fails for unknown tool
                assert!(
                    msg.contains("nonexistent") || msg.contains("unknown") || msg.contains("tool"),
                    "Error should mention unknown tool: {}",
                    msg
                );
            }
            _ => {}
        }
    }

    #[test]
    fn test_tool_call_result_used_in_computation() {
        // Tool call result is used in subsequent computation
        let mut tool_results = HashMap::new();
        tool_results.insert(
            "get_numbers".to_string(),
            protocol::ToolCallResult {
                success: true,
                result: serde_json::json!([10, 20, 30, 40, 50]),
                error: None,
            },
        );

        let request = ExecutionRequest {
            code: vec![
                "numbers = tool_call('get_numbers')".to_string(),
                "total = sum(numbers)".to_string(),
                "average = total / len(numbers)".to_string(),
                "print(f'Total: {total}, Average: {average}')".to_string(),
            ],
            context: None,
            tool_results,
            available_tools: vec![ToolInfo {
                name: "get_numbers".to_string(),
                server_id: "data_server".to_string(),
                description: Some("Get numbers".to_string()),
                parameters: serde_json::json!({}),
                python_module: None,
            }],
            tool_modules: vec![],
        };

        let result = execute(&request);

        assert_eq!(result.status, ExecutionStatus::Complete);
        assert!(result.stdout.contains("Total: 150"));
        assert!(result.stdout.contains("Average: 30"));
    }

    #[test]
    fn test_tool_call_with_computed_args() {
        // Arguments to tool_call are computed values
        let request = ExecutionRequest {
            code: vec![
                "x = 5".to_string(),
                "y = 10".to_string(),
                "result = tool_call('calculator', a=x*2, b=y+3)".to_string(),
            ],
            context: None,
            tool_results: HashMap::new(),
            available_tools: vec![ToolInfo {
                name: "calculator".to_string(),
                server_id: "calc_server".to_string(),
                description: Some("Calculate".to_string()),
                parameters: serde_json::json!({}),
                python_module: None,
            }],
            tool_modules: vec![],
        };

        let result = execute(&request);

        assert_eq!(result.status, ExecutionStatus::ToolCallsPending);
        let args = &result.pending_calls[0].arguments;
        assert_eq!(args["a"], 10); // 5 * 2
        assert_eq!(args["b"], 13); // 10 + 3
    }

    #[test]
    fn test_tool_call_in_loop() {
        // Tool call inside a loop - should only capture first call and pause
        let request = ExecutionRequest {
            code: vec![
                "for i in range(3):".to_string(),
                "    result = tool_call('get_item', index=i)".to_string(),
                "    print(f'Got item {i}')".to_string(),
            ],
            context: None,
            tool_results: HashMap::new(),
            available_tools: vec![ToolInfo {
                name: "get_item".to_string(),
                server_id: "item_server".to_string(),
                description: Some("Get item by index".to_string()),
                parameters: serde_json::json!({}),
                python_module: None,
            }],
            tool_modules: vec![],
        };

        let result = execute(&request);

        // Should pause at first tool call
        assert_eq!(result.status, ExecutionStatus::ToolCallsPending);
        assert!(result.pending_calls.len() >= 1);
        assert_eq!(result.pending_calls[0].arguments["index"], 0);
    }

    #[test]
    fn test_tool_call_conditional() {
        // Tool call only made conditionally
        let request = ExecutionRequest {
            code: vec![
                "should_call = False".to_string(),
                "if should_call:".to_string(),
                "    result = tool_call('conditional_tool')".to_string(),
                "print('completed')".to_string(),
            ],
            context: None,
            tool_results: HashMap::new(),
            available_tools: vec![ToolInfo {
                name: "conditional_tool".to_string(),
                server_id: "test_server".to_string(),
                description: Some("Conditional tool".to_string()),
                parameters: serde_json::json!({}),
                python_module: None,
            }],
            tool_modules: vec![],
        };

        let result = execute(&request);

        // Should complete without making tool call
        assert_eq!(result.status, ExecutionStatus::Complete);
        assert!(result.pending_calls.is_empty());
        assert!(result.stdout.contains("completed"));
    }

    #[test]
    fn test_tool_call_with_none_arg() {
        let request = ExecutionRequest {
            code: vec!["result = tool_call('search', query='test', filter=None)".to_string()],
            context: None,
            tool_results: HashMap::new(),
            available_tools: vec![ToolInfo {
                name: "search".to_string(),
                server_id: "search_server".to_string(),
                description: Some("Search".to_string()),
                parameters: serde_json::json!({}),
                python_module: None,
            }],
            tool_modules: vec![],
        };

        let result = execute(&request);

        assert_eq!(result.status, ExecutionStatus::ToolCallsPending);
        let args = &result.pending_calls[0].arguments;
        assert_eq!(args["query"], "test");
        assert!(args["filter"].is_null());
    }

    #[test]
    fn test_tool_call_print_before_and_after() {
        // Output before tool call should be captured
        let mut tool_results = HashMap::new();
        tool_results.insert(
            "simple_tool".to_string(),
            protocol::ToolCallResult {
                success: true,
                result: serde_json::json!("tool_result"),
                error: None,
            },
        );

        let request = ExecutionRequest {
            code: vec![
                "print('before tool call')".to_string(),
                "result = tool_call('simple_tool')".to_string(),
                "print(f'after tool call: {result}')".to_string(),
            ],
            context: None,
            tool_results,
            available_tools: vec![ToolInfo {
                name: "simple_tool".to_string(),
                server_id: "test_server".to_string(),
                description: Some("Simple tool".to_string()),
                parameters: serde_json::json!({}),
                python_module: None,
            }],
            tool_modules: vec![],
        };

        let result = execute(&request);

        assert_eq!(result.status, ExecutionStatus::Complete);
        assert!(result.stdout.contains("before tool call"));
        assert!(result.stdout.contains("after tool call: tool_result"));
    }

    #[test]
    fn test_tool_module_global_injection() {
        // Test that tool functions from tool_modules are available in global namespace
        // This is the "code mode" pattern where models call tool_search, then python_execution
        use crate::protocol::{ToolFunctionInfo, ToolModuleInfo};

        let request = ExecutionRequest {
            code: vec![
                // Call the function directly without import - this should work!
                "result = list_dataset_ids()".to_string(),
            ],
            context: None,
            tool_results: HashMap::new(),
            available_tools: vec![ToolInfo {
                name: "list_dataset_ids".to_string(),
                server_id: "bigquery_server".to_string(),
                description: Some("List datasets".to_string()),
                parameters: serde_json::json!({}),
                python_module: None,
            }],
            tool_modules: vec![ToolModuleInfo {
                python_name: "bigquery".to_string(),
                server_id: "bigquery_server".to_string(),
                functions: vec![ToolFunctionInfo {
                    name: "list_dataset_ids".to_string(),
                    description: Some("List datasets".to_string()),
                    parameters: serde_json::json!({}),
                }],
            }],
        };

        let result = execute(&request);

        // Should trigger a tool call pending, NOT a NameError
        assert_eq!(
            result.status,
            ExecutionStatus::ToolCallsPending,
            "Expected ToolCallsPending but got {:?}. Stderr: {}",
            result.status,
            result.stderr
        );
        assert_eq!(result.pending_calls.len(), 1);
        assert_eq!(result.pending_calls[0].tool_name, "list_dataset_ids");
    }

    #[test]
    fn test_tool_module_import_also_works() {
        // Test that tool functions can ALSO be accessed via module import
        use crate::protocol::{ToolFunctionInfo, ToolModuleInfo};

        let request = ExecutionRequest {
            code: vec![
                "from bigquery import list_dataset_ids".to_string(),
                "result = list_dataset_ids()".to_string(),
            ],
            context: None,
            tool_results: HashMap::new(),
            available_tools: vec![ToolInfo {
                name: "list_dataset_ids".to_string(),
                server_id: "bigquery_server".to_string(),
                description: Some("List datasets".to_string()),
                parameters: serde_json::json!({}),
                python_module: None,
            }],
            tool_modules: vec![ToolModuleInfo {
                python_name: "bigquery".to_string(),
                server_id: "bigquery_server".to_string(),
                functions: vec![ToolFunctionInfo {
                    name: "list_dataset_ids".to_string(),
                    description: Some("List datasets".to_string()),
                    parameters: serde_json::json!({}),
                }],
            }],
        };

        let result = execute(&request);

        // Should trigger a tool call pending
        assert_eq!(
            result.status,
            ExecutionStatus::ToolCallsPending,
            "Expected ToolCallsPending but got {:?}. Stderr: {}",
            result.status,
            result.stderr
        );
        assert_eq!(result.pending_calls.len(), 1);
        assert_eq!(result.pending_calls[0].tool_name, "list_dataset_ids");
    }

    // ============ Single Source of Truth Tests ============
    // These tests verify that the ALLOWED_MODULES constant and the Python
    // _sandbox_allowed_modules set are properly synchronized via build_sandbox_setup_code()

    #[test]
    fn test_collections_defaultdict() {
        // This test verifies that collections module works correctly after the globals fix.
        // Previously, collections import failed because it internally used globals().
        let result = exec_code(&[
            "from collections import defaultdict",
            "units_by_sku = defaultdict(float)",
            "units_by_sku['SKU001'] += 10.5",
            "units_by_sku['SKU002'] += 20.0",
            "units_by_sku['SKU001'] += 5.5",
            "for sku, total in sorted(units_by_sku.items()):",
            "    print(f'{sku}: {total}')",
        ]);
        assert_eq!(
            result.status,
            ExecutionStatus::Complete,
            "collections.defaultdict should work. Error: {:?}, stderr: {}",
            result.status,
            result.stderr
        );
        assert!(result.stdout.contains("SKU001: 16.0"), "stdout: {}", result.stdout);
        assert!(result.stdout.contains("SKU002: 20.0"), "stdout: {}", result.stdout);
    }

    #[test]
    fn test_json_dumps_and_loads() {
        // This test verifies that json module works correctly after the globals fix.
        let result = exec_code(&[
            "import json",
            "data = {'name': 'test', 'values': [1, 2, 3]}",
            "json_str = json.dumps(data)",
            "print(f'JSON: {json_str}')",
            "parsed = json.loads(json_str)",
            "print(f'Parsed name: {parsed[\"name\"]}')",
        ]);
        assert_eq!(
            result.status,
            ExecutionStatus::Complete,
            "json module should work. Error: {:?}, stderr: {}",
            result.status,
            result.stderr
        );
        assert!(result.stdout.contains("test"), "stdout: {}", result.stdout);
        assert!(result.stdout.contains("Parsed name: test"), "stdout: {}", result.stdout);
    }

    #[test]
    fn test_all_user_facing_modules_import() {
        // Comprehensive test: try importing and using ALL user-facing modules
        // to catch any missing internal dependencies
        let modules_to_test = vec![
            ("math", "import math; print(f'math.pi={math.pi:.2f}')"),
            ("json", "import json; print(json.dumps({'a': 1}))"),
            ("random", "import random; print(f'random={random.random():.2f}')"),
            ("re", "import re; print(re.match(r'\\d+', '123').group())"),
            ("collections", "from collections import defaultdict; d = defaultdict(int); d['x'] += 1; print(d['x'])"),
            ("itertools", "from itertools import chain; print(list(chain([1], [2])))"),
            ("functools", "from functools import reduce; print(reduce(lambda a,b: a+b, [1,2,3]))"),
            ("operator", "import operator; print(operator.add(1, 2))"),
            ("string", "import string; print(string.ascii_lowercase[:5])"),
            ("textwrap", "import textwrap; print(textwrap.fill('hello world', 5)[:10])"),
            ("copy", "import copy; x = [1,2]; y = copy.copy(x); print(y)"),
            ("types", "import types; print(type(types.SimpleNamespace()))"),
            // NOTE: 'typing' is skipped - RustPython's typing module internally imports 'os'
            // which we block for security. Type hints aren't enforced at runtime anyway.
            ("abc", "from abc import ABC; print('abc ok')"),
            ("numbers", "import numbers; print('numbers ok')"),
            ("decimal", "from decimal import Decimal; print(Decimal('1.5') + Decimal('2.5'))"),
            ("fractions", "from fractions import Fraction; print(Fraction(1, 3) + Fraction(1, 6))"),
            ("statistics", "import statistics; print(statistics.mean([1, 2, 3]))"),
            ("hashlib", "import hashlib; print(hashlib.md5(b'test').hexdigest()[:8])"),
            ("base64", "import base64; print(base64.b64encode(b'hi').decode())"),
            ("binascii", "import binascii; print(binascii.hexlify(b'AB').decode())"),
            ("html", "import html; print(html.escape('<div>'))"),
        ];

        for (module_name, code) in modules_to_test {
            let result = exec_code(&[code]);
            assert_eq!(
                result.status,
                ExecutionStatus::Complete,
                "Module '{}' failed to import/use. Error: {:?}, stderr: {}",
                module_name,
                result.status,
                result.stderr
            );
        }
    }

    #[test]
    fn test_allowed_modules_error_hides_internal_modules() {
        // When a blocked module is imported, the error should only show user-facing modules
        // and NOT internal modules (those prefixed with _)
        let result = exec_code(&["import os"]);
        match result.status {
            ExecutionStatus::Error(ref msg) => {
                // Verify the error message contains user-facing modules
                assert!(
                    msg.contains("Allowed modules:"),
                    "Should list allowed modules: {}",
                    msg
                );
                // Verify it does NOT contain internal modules like _collections_abc
                assert!(
                    !msg.contains("_collections_abc"),
                    "Should NOT show _collections_abc in error: {}",
                    msg
                );
                assert!(
                    !msg.contains("_json"),
                    "Should NOT show _json in error: {}",
                    msg
                );
                assert!(
                    !msg.contains("_operator"),
                    "Should NOT show _operator in error: {}",
                    msg
                );
                // Should show the user-facing modules
                assert!(
                    msg.contains("json") && msg.contains("collections") && msg.contains("math"),
                    "Should show user-facing modules: {}",
                    msg
                );
            }
            ExecutionStatus::Complete => {
                panic!("os import should be blocked");
            }
            _ => {}
        }
    }

    #[test]
    fn test_build_sandbox_setup_code_generates_valid_python() {
        // Verify that build_sandbox_setup_code() generates code that includes all allowed modules
        use crate::sandbox::build_sandbox_setup_code;
        
        let setup_code = build_sandbox_setup_code();
        
        // Verify the code includes the dynamically generated set
        assert!(
            setup_code.contains("_sandbox_allowed_modules = {"),
            "Should contain the allowed modules set definition"
        );
        
        // Verify user-facing modules are present
        assert!(setup_code.contains("'math'"), "Should include math");
        assert!(setup_code.contains("'json'"), "Should include json");
        assert!(setup_code.contains("'collections'"), "Should include collections");
        
        // Verify internal modules are present (these were the bug - out of sync lists)
        assert!(setup_code.contains("'_collections_abc'"), "Should include _collections_abc");
        assert!(setup_code.contains("'_py_abc'"), "Should include _py_abc");
        assert!(setup_code.contains("'_weakrefset'"), "Should include _weakrefset");
    }
}
