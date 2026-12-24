import { ApiProperty, ApiPropertyOptional } from '@nestjs/swagger';

export class PackageDiagnostic {
  @ApiProperty({ type: String, description: '稳定诊断码', example: 'MANIFEST_FIELD_INVALID' })
  readonly code!: string;

  @ApiPropertyOptional({ type: String, description: '包内文件路径或清单字段路径', example: 'plugin.json#/icon' })
  readonly path?: string;

  @ApiProperty({ type: String, description: '面向开发者的中文可读说明' })
  readonly message!: string;
}

export class CenterErrorDetail {
  @ApiProperty({ type: String, description: '稳定原因码', example: 'SERVICE_UNAVAILABLE' })
  readonly code!: string;

  @ApiProperty({ type: String, description: '脱敏错误说明' })
  readonly message!: string;

  @ApiProperty({ type: String, format: 'uuid', description: '服务端生成的请求关联标识' })
  readonly request_id!: string;

  @ApiPropertyOptional({ type: [PackageDiagnostic], description: '插件包校验失败时的结构化诊断列表（最多 20 条）' })
  readonly diagnostics?: PackageDiagnostic[];
}

export class CenterErrorResponse {
  @ApiProperty({ type: CenterErrorDetail })
  readonly error!: CenterErrorDetail;
}
