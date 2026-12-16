<!-- 1.0.0 -->
### 从 BIM 提取研磨区域的参考点云

本地模型选 multipart/form-data 的 file 上传 LOD ZIP。包内仅有一个 manifest.json，保留相对资源目录。resolution_m 是米制采样步长，范围 0.005–1，默认 0.05。步长越小点越密，先用 0.1 验证范围再提高精度。直接传 application/zip 使用默认步长。

在线模型用 JSON，提供 BIMBase 的 access_token，再从 manifest_urn 与 viewing 中选择一个。服务端必须配置上游。不要把网关 Bearer 填入模型凭证字段。422 时检查资源引用和模型格式，502 时核对上游授权。

成功响应是局部米制 XYZ 二进制 model.pcd，可作为三维配准参考云。下方脚本生成一块三角形地板并检查 PCD 文件头。需要保存时将 response 字节写入文件。
