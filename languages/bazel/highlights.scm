; Starlark / Bazel highlighting for Zed.
; Adapted from tree-sitter-starlark's queries (MIT, Amaan Qureshi; originally
; from tree-sitter-python, MIT, Max Brunsfeld) and mapped to Zed capture names.
; Later patterns take precedence over earlier ones.

(identifier) @variable

((identifier) @type
  (#match? @type "^[A-Z].*[a-z]"))
((identifier) @constant
  (#match? @constant "^[A-Z][A-Z_0-9]*$"))

; Calls: rule / macro / function invocations
(call
  function: (identifier) @function)
(call
  function: (attribute
    attribute: (identifier) @function))

((call
  function: (identifier) @function.builtin)
  (#any-of? @function.builtin
    "all" "any" "bool" "dict" "dir" "enumerate" "fail" "float" "getattr" "hasattr"
    "hash" "int" "len" "list" "max" "min" "print" "range" "repr" "reversed"
    "sorted" "str" "tuple" "type" "zip" "struct" "select" "glob" "depset"
    "Label" "provider" "rule" "aspect" "attr" "native" "package" "exports_files"
    "licenses" "package_group" "existing_rule" "existing_rules" "module"
    "bazel_dep" "use_extension" "use_repo" "use_repo_rule" "register_toolchains"
    "register_execution_platforms" "local_path_override" "git_override"
    "archive_override" "single_version_override" "multiple_version_override"
    "include" "repository_rule" "module_extension" "tag_class" "visibility"
    "subpackages" "macro"))

; load("…", "sym") is an import
((call
  function: (identifier) @keyword
  arguments: (argument_list (string) @string.special))
  (#eq? @keyword "load"))

(function_definition
  name: (identifier) @function)

(parameters (identifier) @variable.parameter)
(default_parameter name: (identifier) @variable.parameter)
(typed_parameter (identifier) @variable.parameter)
(typed_default_parameter name: (identifier) @variable.parameter)
(lambda_parameters (identifier) @variable.parameter)
(list_splat_pattern (identifier) @variable.parameter)
(dictionary_splat_pattern (identifier) @variable.parameter)

; Rule attributes: name = …, srcs = …, deps = …
(keyword_argument
  name: (identifier) @property)

(attribute
  attribute: (identifier) @property)

; Literals
(none) @constant.builtin
[(true) (false)] @boolean
(integer) @number
(float) @number
(comment) @comment

(string) @string
[(escape_sequence) (escape_interpolation)] @string.escape

; Bazel labels inside strings: //pkg:target, :target, @repo//pkg
((string (string_content) @string.special)
  (#match? @string.special "^(@@?[A-Za-z0-9_.~+-]*)?//|^:[^ ]"))

; The target name
(keyword_argument
  name: (identifier) @_name
  value: (string (string_content) @label)
  (#eq? @_name "name"))

[
  "-" "-=" "!=" "*" "**" "**=" "*=" "/" "//" "//=" "/=" "&" "&=" "%" "%="
  "^" "^=" "+" "+=" "<" "<<" "<<=" "<=" "=" "==" ">" ">=" ">>" ">>=" "|"
  "|=" "~"
] @operator

[
  "and" "in" "not" "or" "def" "lambda" "pass" "return" "if" "elif" "else"
  "for" "break" "continue"
] @keyword

["(" ")" "[" "]" "{" "}"] @punctuation.bracket
["," "." ":"] @punctuation.delimiter
