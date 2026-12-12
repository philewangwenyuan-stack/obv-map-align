"""Draw two height bands and local wall/column checks from actual coordinates."""
from pathlib import Path
import sys
import numpy as np
import matplotlib
matplotlib.use('Agg')
import matplotlib.pyplot as plt
from matplotlib.font_manager import FontProperties
from scipy.spatial import cKDTree

font = FontProperties(fname=sys.argv[3])
out = Path(sys.argv[2])


def read(p, n):
    with open(p, 'rb') as f:
        while not f.readline().startswith(b'DATA binary'):
            if not f.peek(1):
                raise ValueError('expected binary XYZ or XYZI')
        return np.fromfile(f, '<f4').reshape(-1, n)[:, :3]


ref = read(sys.argv[1], 3)
mov = read(out/'aligned.pcd', 4)
navy, blue, orange = '#132c44', '#2165bc', '#eb6522'
fig = plt.figure(figsize=(13, 9.5), facecolor='#f1f5f8')
def label(x, y, title, size, color=navy):
    fig.text(x,y,title,fontsize=size,fontproperties=font,color=color)


label(.045,.937,'三层点云配准   /   候选位姿复核',23)
label(.045,.898,'BIM 局部坐标  ·  单位 m  ·  俯视图  ·  仅裁剪预览范围，输出点云保留全部现场点',12)
label(.69,.938,'●  BIM 结构',15,blue)
label(.83,.938,'●  现场 SLAM',15,orange)
for i,(lo,hi,title) in enumerate([(9.55,11.9,'01    墙柱高度带'),(12.38,12.9,'02    梁底高度带')]):
    left=.045+i*.49
    label(left,.84,title,16)
    label(left+.255,.84,'Z  %.2f – %.2f m'%(lo,hi),12)
    ax=fig.add_axes([left,.123,.425,.69])
    for p,c,s,alpha in [(ref,blue,1.5,.65),(mov,orange,1.35,.75)]:
        m=(p[:,2]>=lo)&(p[:,2]<=hi)
        ax.scatter(p[m,0],p[m,1],s=s,c=c,alpha=alpha,edgecolors='none',zorder=3)
    ax.set_xlim(5,43)
    ax.set_ylim(2,49)
    ax.set_aspect('equal')
    ax.tick_params(colors='#586f86',labelsize=10,length=0,pad=5)
    ax.grid(color='#e3eaf0',linewidth=.65)
    for spine in ax.spines.values():
        spine.set_color('#d4e0e9')
label(.045,.055,'重点检查蓝橙线条重合的位置。现场有模型外点和额外构件，颜色表示来源，不代表误差大小。',12)
fig.savefig(out/'preview.png',dpi=130)
plt.close(fig)

fig=plt.figure(figsize=(12,5.3),facecolor='#f1f5f8')
label(.04,.91,'局部复核   /   墙柱截面放大',19)
label(.665,.91,'●  BIM 结构',13,blue)
label(.825,.91,'●  现场 SLAM',13,orange)
for i,(cx,cy) in enumerate([(13,11.55),(20,20.85),(25.15,26.35)]):
    left=.047+i*.328
    ax=fig.add_axes([left,.176,.282,.64])
    for p,c,s in [(ref,blue,6),(mov,orange,4)]:
        m=(p[:,2]>=9.55)&(p[:,2]<=11.9)&(abs(p[:,0]-cx)<1.4)&(abs(p[:,1]-cy)<1.4)
        ax.scatter(p[m,0],p[m,1],s=s,c=c,alpha=.67,edgecolors='none',zorder=3)
    ax.set_xlim(cx-1.4,cx+1.4)
    ax.set_ylim(cy-1.4,cy+1.4)
    ax.set_aspect('equal')
    ax.tick_params(colors='#586f86',labelsize=9,length=0,pad=4)
    ax.grid(color='#e3eaf0',linewidth=.7)
    for spine in ax.spines.values():
        spine.set_color('#d4e0e9')
label(.04,.052,'选取三个局部窗口查看结构偏差，未做局部二次对齐。坐标单位为米。',11)
fig.savefig(out/'details.png',dpi=125)
