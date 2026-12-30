### 点云分块与裁剪 1.0.0

将米制 PCD 上传文件中心，在 inputs.cloud 指定同项目文件 UUID，或在 dataset_versions.cloud 指定米制版本 UUID。只支持 ASCII 或小端 binary 的 float32 XYZ 和可选 intensity。单文件不超过 2 GiB、1 亿点，坐标绝对值小于 10⁷ 米。不能含非有限值。最多 50 万个非空块，索引上限 4 GiB。

参数均可省略。tile_m 指按世界原点对齐的立方块边长，支持 4、8、16、32、64 米，默认 16。lod 默认 0 保留原始点，1、2、3 分别以块边长的 1/64、1/32、1/16 为体素边长，保留各体素的首个原始点。roi 为 [xmin,ymin,zmin,xmax,ymax,zmax]，单位米，含下界不含上界，默认全域。先选层再裁剪，精确裁剪选 0。

轮询到 SUCCEEDED 后读取 results。files 中 cloud.pcd 为二进制点云，tiles.csv 的 tile_x/y/z 是有符号块号，level 是层级，first_point 是输出中从零起算的点偏移，count 为点数。report_file_id 是 JSON 报告。input_points、output_points 分别为输入和输出点数，tiles 为输出块数，voxel_m 为采样间距，intensity 表示是否保留强度，cache 为 hit 或 miss，source 和 source_sha256 标识输入。空结果保留点数为零的文件头。参数错误 400，超过输入限制 413，格式错误任务失败 422。缓存可随时清理，文件 ID 和版本始终需要授权。
