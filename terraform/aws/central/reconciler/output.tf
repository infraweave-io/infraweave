output "role_arn" {
  description = "The reconciler Lambda's role; null outside the primary region."
  value       = one(aws_iam_role.reconciler[*].arn)
}

output "function_name" {
  value = aws_lambda_function.reconciler.function_name
}
