; Run buttons on Bazel targets in BUILD files.
; Every call with a literal `name = "…"` gets a `bazel-target` runnable (build).
; Test rules additionally get `bazel-test`, binaries `bazel-binary`.
; Captures become task variables: $ZED_CUSTOM_bazel_rule, $ZED_CUSTOM_bazel_target_name.

(
  (expression_statement
    (call
      function: (_) @bazel_rule @run
      arguments: (argument_list
        (keyword_argument
          name: (identifier) @_name_kw
          value: (string (string_content) @bazel_target_name)))))
  (#eq? @_name_kw "name")
  (#set! tag bazel-target)
)

(
  (expression_statement
    (call
      function: (_) @bazel_rule @run
      arguments: (argument_list
        (keyword_argument
          name: (identifier) @_name_kw
          value: (string (string_content) @bazel_target_name)))))
  (#eq? @_name_kw "name")
  (#match? @bazel_rule "(_test|_test_suite|^test_suite)$")
  (#set! tag bazel-test)
)

(
  (expression_statement
    (call
      function: (_) @bazel_rule @run
      arguments: (argument_list
        (keyword_argument
          name: (identifier) @_name_kw
          value: (string (string_content) @bazel_target_name)))))
  (#eq? @_name_kw "name")
  (#match? @bazel_rule "_binary$")
  (#set! tag bazel-binary)
)
