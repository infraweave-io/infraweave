output "lambda_arn" {
  description = "The trigger's ARN. To attach it with the CI bridge, pass the user-pool module an ARN built from the function name instead (see README.md): this output would close a dependency cycle."
  value       = aws_lambda_function.pre_token_generation.arn
}

output "lambda_function_name" {
  description = "Function name, for reading its logs"
  value       = aws_lambda_function.pre_token_generation.function_name
}

output "log_group_name" {
  description = "CloudWatch log group the trigger writes to"
  value       = aws_cloudwatch_log_group.pre_token_generation.name
}

output "execution_role_arn" {
  description = "The Lambda's execution role, in case it needs further grants"
  value       = aws_iam_role.pre_token_generation.arn
}
